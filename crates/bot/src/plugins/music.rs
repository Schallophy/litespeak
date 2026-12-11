//! Music playback: a queue, a cancellable decoder and a paced audio writer.
//!
//! Decoding runs on a worker thread; the bot event loop only copies a 20 ms
//! block into the session on its own tick. The session's audio queue is paced
//! in real time, so a long file is never pushed in one burst.

use std::collections::VecDeque;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::command::{CommandSpec, Invocation, Scope};
use crate::config::MusicConfig;
use crate::permissions::Capability;
use crate::plugin::{Context, Plugin};

const SAMPLE_RATE: u32 = 48_000;
const BLOCK: usize = (SAMPLE_RATE / 50) as usize;
const STEP: Duration = Duration::from_millis(20);

const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "play",
        aliases: &[],
        capability: Capability::MusicPlay,
        scope: Scope::Channel,
        usage: "!play <文件|URL>",
        help: "加入播放队列。",
    },
    CommandSpec {
        name: "queue",
        aliases: &[],
        capability: Capability::MusicPlay,
        scope: Scope::Channel,
        usage: "!queue",
        help: "查看当前曲目和队列。",
    },
    CommandSpec {
        name: "nowplaying",
        aliases: &["np"],
        capability: Capability::MusicPlay,
        scope: Scope::Channel,
        usage: "!np",
        help: "查看当前曲目和播放进度。",
    },
    CommandSpec {
        name: "pause",
        aliases: &[],
        capability: Capability::MusicControl,
        scope: Scope::Channel,
        usage: "!pause",
        help: "暂停播放。",
    },
    CommandSpec {
        name: "resume",
        aliases: &[],
        capability: Capability::MusicControl,
        scope: Scope::Channel,
        usage: "!resume",
        help: "继续播放。",
    },
    CommandSpec {
        name: "skip",
        aliases: &[],
        capability: Capability::MusicControl,
        scope: Scope::Channel,
        usage: "!skip",
        help: "跳到下一首。",
    },
    CommandSpec {
        name: "stop",
        aliases: &[],
        capability: Capability::MusicControl,
        scope: Scope::Channel,
        usage: "!stop",
        help: "停止播放并清空队列。",
    },
    CommandSpec {
        name: "volume",
        aliases: &[],
        capability: Capability::MusicControl,
        scope: Scope::Channel,
        usage: "!volume [0-100]",
        help: "查看或设置 bot 输出音量。",
    },
    CommandSpec {
        name: "join",
        aliases: &[],
        capability: Capability::MusicControl,
        scope: Scope::Channel,
        usage: "!join [频道]",
        help: "加入音乐频道；不给频道则用配置值。",
    },
    CommandSpec {
        name: "leave",
        aliases: &[],
        capability: Capability::MusicControl,
        scope: Scope::Channel,
        usage: "!leave",
        help: "停止播放并回到 idle 频道。",
    },
];

struct Track {
    id: u64,
    source: String,
    title: String,
    pcm: Option<Arc<Vec<i16>>>,
}

struct Playing {
    title: String,
    pcm: Arc<Vec<i16>>,
    position: usize,
}

enum DecodeResult {
    Loaded {
        id: u64,
        title: String,
        pcm: Arc<Vec<i16>>,
    },
    Failed {
        id: u64,
        source: String,
        error: String,
    },
}

pub struct MusicPlugin {
    config: MusicConfig,
    queue: VecDeque<Track>,
    current: Option<Playing>,
    decode: Option<Receiver<DecodeResult>>,
    next_audio: Instant,
    paused: bool,
    volume: u8,
    next_id: u64,
    auto_join: bool,
    auto_join_at: Instant,
}

impl MusicPlugin {
    fn try_auto_join(&mut self, ctx: &Context, now: Instant) {
        if !self.auto_join || now < self.auto_join_at {
            return;
        }
        let Some(channel) = self.config.channel.as_deref() else {
            self.auto_join = false;
            return;
        };
        let Some(channel_id) = ctx.find_channel(channel) else {
            // The channel tree may not have arrived with the connect event.
            self.auto_join_at = now + Duration::from_secs(2);
            return;
        };
        self.auto_join = false;
        if ctx.snapshot.own_channel_id == Some(channel_id) {
            return;
        }
        let error = ctx.session.exec(
            "join_channel",
            &json!({ "channelId": channel_id }).to_string(),
        );
        if !error.is_empty() {
            log::warn!("could not join music channel {channel:?}: {error}");
        }
    }

    pub fn new(config: MusicConfig) -> MusicPlugin {
        let volume = config.volume.min(100);
        MusicPlugin {
            config,
            queue: VecDeque::new(),
            current: None,
            decode: None,
            next_audio: Instant::now(),
            paused: false,
            volume,
            next_id: 1,
            auto_join: false,
            auto_join_at: Instant::now(),
        }
    }

    fn pending(&self) -> usize {
        self.queue.len() + usize::from(self.current.is_some())
    }

    fn start_next_decode(&mut self) {
        if self.decode.is_some() || self.current.is_some() {
            return;
        }
        let Some(track) = self.queue.front() else {
            return;
        };
        if track.pcm.is_some() {
            self.start_current();
            return;
        }
        let id = track.id;
        let source = track.source.clone();
        let title = track.title.clone();
        let limit = self.config.max_track_seconds;
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = match decode(&source, limit) {
                Ok(pcm) => DecodeResult::Loaded {
                    id,
                    title,
                    pcm: Arc::new(pcm),
                },
                Err(error) => DecodeResult::Failed { id, source, error },
            };
            let _ = sender.send(result);
        });
        self.decode = Some(receiver);
        log::info!("decoding a track");
    }

    fn start_current(&mut self) {
        let Some(track) = self.queue.pop_front() else {
            return;
        };
        let Some(pcm) = track.pcm else {
            self.queue.push_front(track);
            return;
        };
        log::info!("playing an audio track");
        self.current = Some(Playing {
            title: track.title,
            pcm,
            position: 0,
        });
        self.paused = false;
        self.next_audio = Instant::now();
    }

    fn stop_playback(&mut self, ctx: &Context) {
        self.current = None;
        self.queue.clear();
        self.decode = None;
        self.paused = false;
        ctx.session.audio_reset();
    }

    fn handle_decode_result(&mut self, ctx: &Context, result: DecodeResult) {
        match result {
            DecodeResult::Loaded { id, title, pcm } => {
                if let Some(track) = self.queue.iter_mut().find(|track| track.id == id) {
                    track.pcm = Some(pcm);
                    track.title = title;
                }
                if self.current.is_none() {
                    self.start_current();
                }
            }
            DecodeResult::Failed { id, source, error } => {
                self.queue.retain(|track| track.id != id);
                ctx.say_channel(&format!("无法播放 {}: {error}", display_title(&source)));
                if self.current.is_none() {
                    self.start_next_decode();
                }
            }
        }
    }

    fn write_audio(&mut self, ctx: &Context, now: Instant) {
        let Some(current) = self.current.as_mut() else {
            return;
        };
        if self.paused || now < self.next_audio {
            return;
        }
        let end = (current.position + BLOCK).min(current.pcm.len());
        let mut block = Vec::with_capacity(end.saturating_sub(current.position));
        let volume = i32::from(self.volume);
        for sample in &current.pcm[current.position..end] {
            let scaled =
                (i32::from(*sample) * volume / 100).clamp(i32::from(i16::MIN), i32::from(i16::MAX));
            block.push(scaled as i16);
        }
        if !block.is_empty() {
            ctx.session.audio_write(&block);
        }
        current.position = end;
        self.next_audio = now + STEP;
        if current.position >= current.pcm.len() {
            self.current = None;
            self.paused = false;
            self.start_next_decode();
        }
    }
}

impl Plugin for MusicPlugin {
    fn name(&self) -> &'static str {
        "music"
    }

    fn commands(&self) -> &'static [CommandSpec] {
        COMMANDS
    }

    fn on_connected(&mut self, _ctx: &Context) {
        if self.config.channel.is_some() {
            self.auto_join = true;
            self.auto_join_at = Instant::now();
        }
    }

    fn on_tick(&mut self, ctx: &Context, now: Instant) {
        self.try_auto_join(ctx, now);
        let result = match self.decode.as_ref() {
            Some(receiver) => match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    self.decode = None;
                    None
                }
            },
            None => None,
        };
        if let Some(result) = result {
            self.decode = None;
            self.handle_decode_result(ctx, result);
        }
        if self.current.is_none() && self.decode.is_none() {
            if self.queue.front().is_some_and(|track| track.pcm.is_some()) {
                self.start_current();
            } else {
                self.start_next_decode();
            }
        }
        self.write_audio(ctx, now);
    }

    fn on_command(&mut self, ctx: &Context, command: &Invocation) {
        match command.name.as_str() {
            "play" => self.play(ctx, command),
            "queue" => self.queue(ctx),
            "nowplaying" => self.now_playing(ctx),
            "pause" => self.pause(ctx),
            "resume" => self.resume(ctx),
            "skip" => self.skip(ctx),
            "stop" => {
                self.stop_playback(ctx);
                ctx.reply("已停止并清空队列。");
            }
            "volume" => self.volume(ctx, command),
            "join" => self.join(ctx, command),
            "leave" => self.leave(ctx),
            _ => {}
        }
    }

    fn on_reload(&mut self, config: &crate::config::Config) {
        self.config.max_queue = config.music.max_queue;
        self.config.max_track_seconds = config.music.max_track_seconds;
        self.config.allow_urls = config.music.allow_urls;
        self.config.media_dir = config.music.media_dir.clone();
        self.volume = config.music.volume.min(100);
    }
}

impl MusicPlugin {
    fn play(&mut self, ctx: &Context, command: &Invocation) {
        let Some(source) = command.args.first() else {
            ctx.reply("用法：!play <文件|URL>");
            return;
        };
        if self.pending() >= self.config.max_queue {
            ctx.reply("队列已满。");
            return;
        }
        let source = match self.prepare_source(source) {
            Ok(source) => source,
            Err(error) => {
                ctx.reply(&error);
                return;
            }
        };
        let title = display_title(&source);
        self.queue.push_back(Track {
            id: self.next_id,
            source,
            title: title.clone(),
            pcm: None,
        });
        self.next_id += 1;
        let starting = self.current.is_none() && self.decode.is_none();
        self.start_next_decode();
        if starting {
            ctx.reply(&format!("开始加载：{title}"));
        } else {
            ctx.reply(&format!("已加入队列：{title}"));
        }
    }

    fn prepare_source(&self, source: &str) -> Result<String, String> {
        let source = source.trim();
        if source.is_empty() {
            return Err("缺少文件或 URL。".to_string());
        }
        let lower = source.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            if !self.config.allow_urls {
                return Err("URL 播放未启用。".to_string());
            }
            return Ok(source.to_string());
        }
        if source.contains("://") {
            return Err("只支持本地文件和 http(s) URL。".to_string());
        }
        if let Some(directory) = self.config.media_dir.as_deref() {
            let directory = directory
                .canonicalize()
                .map_err(|error| format!("media_dir 不可用：{error}"))?;
            let file = std::path::Path::new(source)
                .canonicalize()
                .map_err(|error| format!("找不到文件：{error}"))?;
            if !file.starts_with(&directory) {
                return Err("文件不在 media_dir 内。".to_string());
            }
            return Ok(file.to_string_lossy().into_owned());
        }
        Ok(source.to_string())
    }

    fn queue(&self, ctx: &Context) {
        if self.current.is_none() && self.queue.is_empty() {
            ctx.reply("队列为空。");
            return;
        }
        let mut parts = Vec::new();
        if let Some(current) = &self.current {
            parts.push(format!("正在播放：{}", current.title));
        }
        for (index, track) in self.queue.iter().take(10).enumerate() {
            parts.push(format!("{}. {}", index + 1, track.title));
        }
        if self.queue.len() > 10 {
            parts.push(format!("…还有 {} 首", self.queue.len() - 10));
        }
        ctx.reply(&parts.join(" · "));
    }

    fn now_playing(&self, ctx: &Context) {
        let Some(current) = &self.current else {
            ctx.reply("没有在播放。");
            return;
        };
        let seconds = current.position / SAMPLE_RATE as usize;
        let total = current.pcm.len() / SAMPLE_RATE as usize;
        ctx.reply(&format!(
            "{} · {seconds}s / {total}s{}",
            current.title,
            if self.paused { " · 已暂停" } else { "" }
        ));
    }

    fn pause(&mut self, ctx: &Context) {
        if self.current.is_none() {
            ctx.reply("没有在播放。");
            return;
        }
        self.paused = true;
        ctx.reply("已暂停。");
    }

    fn resume(&mut self, ctx: &Context) {
        if self.current.is_none() {
            ctx.reply("没有在播放。");
            return;
        }
        self.paused = false;
        self.next_audio = Instant::now();
        ctx.reply("继续播放。");
    }

    fn skip(&mut self, ctx: &Context) {
        if self.current.is_none() && self.queue.is_empty() {
            ctx.reply("没有可跳过的曲目。");
            return;
        }
        let loading = self.current.is_none() && self.decode.is_some();
        self.current = None;
        self.decode = None;
        if loading {
            self.queue.pop_front();
        }
        ctx.session.audio_reset();
        self.start_next_decode();
        ctx.reply("已跳过。");
    }

    fn volume(&mut self, ctx: &Context, command: &Invocation) {
        let Some(value) = command.args.first() else {
            ctx.reply(&format!("当前音量：{}", self.volume));
            return;
        };
        match value.parse::<u8>() {
            Ok(volume) if volume <= 100 => {
                self.volume = volume;
                ctx.reply(&format!("音量：{volume}"));
            }
            _ => ctx.reply("用法：!volume <0-100>"),
        }
    }

    fn join(&mut self, ctx: &Context, command: &Invocation) {
        let channel = command
            .args
            .first()
            .cloned()
            .or_else(|| self.config.channel.clone());
        let Some(channel) = channel else {
            ctx.reply("用法：!join <频道>");
            return;
        };
        let Some(channel_id) = ctx.find_channel(&channel) else {
            ctx.reply("找不到频道。");
            return;
        };
        if ctx.snapshot.own_channel_id == Some(channel_id) {
            ctx.reply("我已经在这个频道。");
            return;
        }
        let error = ctx.session.exec(
            "join_channel",
            &json!({ "channelId": channel_id }).to_string(),
        );
        if error.is_empty() {
            ctx.reply(&format!("已加入 {channel}。"));
        } else {
            ctx.reply(&format!("加入失败：{error}"));
        }
    }

    fn leave(&mut self, ctx: &Context) {
        let Some(idle) = self.config.idle_channel.clone() else {
            ctx.reply("没有配置 idle 频道。");
            return;
        };
        let Some(channel_id) = ctx.find_channel(&idle) else {
            ctx.reply("找不到 idle 频道。");
            return;
        };
        self.stop_playback(ctx);
        let error = ctx.session.exec(
            "join_channel",
            &json!({ "channelId": channel_id }).to_string(),
        );
        if error.is_empty() {
            ctx.reply(&format!("已回到 {idle}。"));
        } else {
            ctx.reply(&format!("离开失败：{error}"));
        }
    }
}

fn display_title(source: &str) -> String {
    if source.contains("://") {
        return source
            .rsplit('/')
            .next()
            .filter(|part| !part.is_empty())
            .unwrap_or(source)
            .to_string();
    }
    std::path::Path::new(source)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| source.to_string())
}

fn decode(source: &str, max_seconds: u64) -> Result<Vec<i16>, String> {
    let mut command = Command::new("ffmpeg");
    command.args(["-nostdin", "-v", "error"]);
    if source.starts_with("http://") || source.starts_with("https://") {
        command.args(["-rw_timeout", "15000000"]);
    }
    command.args([
        "-i",
        source,
        "-t",
        &max_seconds.to_string(),
        "-f",
        "s16le",
        "-acodec",
        "pcm_s16le",
        "-ac",
        "1",
        "-ar",
        &SAMPLE_RATE.to_string(),
        "-",
    ]);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not run ffmpeg: {error}"))?;

    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .ok_or("ffmpeg produced no output")?
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read ffmpeg output: {error}"))?;
    let output = child
        .wait_with_output()
        .map_err(|error| format!("ffmpeg did not finish: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    if bytes.is_empty() {
        return Err("文件解码后没有音频".to_string());
    }
    Ok(bytes
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_drop_the_directory() {
        assert_eq!(display_title("/tmp/Alice - Song.mp3"), "Alice - Song.mp3");
        assert_eq!(display_title("https://example.com/a.mp3"), "a.mp3");
    }
}

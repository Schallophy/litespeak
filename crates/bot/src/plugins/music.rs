//! The music plugin: a queue, a search that behaves like a music app, and the
//! login that makes playback possible.
//!
//! The plugin never sees a URL. It asks a [`Source`] for tracks and for the
//! stream of a track, and the source decides where the bytes come from.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::command::{CommandSpec, Invocation, Scope};
use crate::config::MusicConfig;
use crate::music::kugou::KugouSource;
use crate::music::login_store::{self, StoredLogin};
use crate::music::source::{PlayError, Source, SourceKind, Stream, Track};
use crate::permissions::Capability;
use crate::plugin::{Context, Plugin};

const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "play",
        aliases: &[],
        capability: Capability::MusicPlay,
        scope: Scope::Channel,
        usage: "!play <歌名 歌手>",
        help: "搜索并播放第一首匹配的歌。",
    },
    CommandSpec {
        name: "search",
        aliases: &[],
        capability: Capability::MusicPlay,
        scope: Scope::Channel,
        usage: "!search <关键词>",
        help: "列出搜索结果，用 !pick 选一首。",
    },
    CommandSpec {
        name: "pick",
        aliases: &[],
        capability: Capability::MusicPlay,
        scope: Scope::Channel,
        usage: "!pick <序号>",
        help: "播放上一次搜索结果的第几首。",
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
    CommandSpec {
        name: "login",
        aliases: &[],
        capability: Capability::MusicPlay,
        scope: Scope::Anywhere,
        usage: "!login <手机号>",
        help: "向手机号发送酷狗登录验证码。",
    },
    CommandSpec {
        name: "code",
        aliases: &[],
        capability: Capability::MusicPlay,
        scope: Scope::Anywhere,
        usage: "!code <验证码>",
        help: "用收到的验证码完成酷狗登录。",
    },
    CommandSpec {
        name: "logout",
        aliases: &[],
        capability: Capability::MusicPlay,
        scope: Scope::Anywhere,
        usage: "!logout",
        help: "退出酷狗登录，换一个账号。",
    },
];

/// A queued item.
#[derive(Debug, Clone)]
struct Queued {
    track: Track,
}

/// What is playing right now.
struct Playing {
    track: Track,
    stream: Box<dyn Stream>,
    /// Samples written so far, for the progress line.
    position: usize,
}

/// The search results a listener can pick from.
#[derive(Debug, Clone, Default)]
struct Results {
    tracks: Vec<Track>,
    expires_at: Option<Instant>,
}

pub struct MusicPlugin {
    config: MusicConfig,
    source: Arc<KugouSource>,
    queue: VecDeque<Queued>,
    current: Option<Playing>,
    results: Results,
    paused: bool,
    volume: u8,
    next_audio: Instant,
    auto_join: bool,
    auto_join_at: Instant,
    /// The phone number a login code was sent to. It is held only until the
    /// code comes back, and never written to disk.
    pending_mobile: Option<String>,
    /// The login state on disk.
    stored: StoredLogin,
    login_path: std::path::PathBuf,
    /// When the token was last renewed.
    last_refresh: Instant,
}

impl MusicPlugin {
    pub fn new(config: MusicConfig, login_path: std::path::PathBuf) -> MusicPlugin {
        let stored = login_store::load(&login_path).unwrap_or_default();
        let source = KugouSource::new(config.clone(), stored.to_state());
        let volume = config.volume.min(100);
        MusicPlugin {
            config,
            source: Arc::new(source),
            queue: VecDeque::new(),
            current: None,
            results: Results::default(),
            paused: false,
            volume,
            next_audio: Instant::now(),
            auto_join: false,
            auto_join_at: Instant::now(),
            pending_mobile: None,
            stored,
            login_path,
            last_refresh: Instant::now(),
        }
    }

    fn pending(&self) -> usize {
        self.queue.len() + usize::from(self.current.is_some())
    }

    fn stop_playback(&mut self, ctx: &Context) {
        if let Some(current) = self.current.as_mut() {
            current.stream.cancel();
        }
        self.current = None;
        self.queue.clear();
        self.paused = false;
        ctx.session.audio_reset();
    }

    fn try_auto_join(&mut self, ctx: &Context, now: Instant) {
        if !self.auto_join || now < self.auto_join_at {
            return;
        }
        let Some(channel) = self.config.channel.as_deref() else {
            self.auto_join = false;
            return;
        };
        let Some(channel_id) = ctx.find_channel(channel) else {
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

    /// Starts the next queued track, or reports why it could not.
    fn start_next(&mut self, ctx: &Context) {
        if self.current.is_some() {
            return;
        }
        let Some(queued) = self.queue.pop_front() else {
            return;
        };
        match self.source.play(&queued.track) {
            Ok(stream) => {
                log::info!("playing a track");
                self.current = Some(Playing {
                    track: queued.track,
                    stream,
                    position: 0,
                });
                self.paused = false;
                self.next_audio = Instant::now();
            }
            Err(error) => {
                ctx.say_channel(&format!("无法播放 {}：{error}", queued.track.describe()));
                // Keep the queue moving: one bad track must not stop the rest.
                self.start_next(ctx);
            }
        }
    }

    fn write_audio(&mut self, ctx: &Context, now: Instant) {
        let Some(current) = self.current.as_mut() else {
            return;
        };
        if self.paused {
            return;
        }
        if now < self.next_audio {
            return;
        }
        let Some(block) = current.stream.next_block() else {
            // The stream ended or failed. Either way the track is over.
            self.current = None;
            self.paused = false;
            ctx.session.audio_reset();
            self.start_next(ctx);
            return;
        };
        if !block.is_empty() {
            let volume = i32::from(self.volume);
            let scaled: Vec<i16> = block
                .iter()
                .map(|sample| {
                    let value = (i32::from(*sample) * volume / 100)
                        .clamp(i32::from(i16::MIN), i32::from(i16::MAX));
                    value as i16
                })
                .collect();
            ctx.session.audio_write(&scaled);
            current.position += block.len();
        }
        self.next_audio = now + Duration::from_millis(20);
    }

    fn search_results_expired(&self, now: Instant) -> bool {
        self.results.expires_at.is_some_and(|expiry| now > expiry)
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

        // The upstream token lasts about a month. Renew it well before that so
        // a long-lived bot does not wake up unable to play.
        if now.saturating_duration_since(self.last_refresh)
            >= Duration::from_secs(login_store::REFRESH_AFTER_SECONDS)
            && self.stored.refresh_due(now_seconds())
        {
            self.last_refresh = now;
            match self.source.refresh_login() {
                Ok(state) => {
                    self.stored = StoredLogin::from_state(&state);
                    self.stored.note_checked();
                    if let Err(error) = login_store::save(&self.login_path, &self.stored) {
                        log::warn!("could not save the renewed login: {error}");
                    }
                }
                Err(error) => log::warn!("could not renew the music login: {error}"),
            }
        }

        self.write_audio(ctx, now);
    }

    fn on_command(&mut self, ctx: &Context, command: &Invocation) {
        match command.name.as_str() {
            "play" => self.play(ctx, command),
            "search" => self.search(ctx, command),
            "pick" => self.pick(ctx, command),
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
            "login" => self.login(ctx, command),
            "code" => self.code(ctx, command),
            "logout" => self.logout(ctx),
            _ => {}
        }
    }

    fn on_reload(&mut self, config: &crate::config::Config) {
        self.config.max_queue = config.music.max_queue;
        self.config.max_track_seconds = config.music.max_track_seconds;
        self.config.allow_urls = config.music.allow_urls;
        self.config.media_dir = config.music.media_dir.clone();
        self.config.ffmpeg = config.music.ffmpeg.clone();
        self.volume = config.music.volume.min(100);
    }
}

impl MusicPlugin {
    fn play(&mut self, ctx: &Context, command: &Invocation) {
        let query = command.args.join(" ");
        if query.trim().is_empty() {
            ctx.reply("用法：!play <歌名 歌手>");
            return;
        }
        let tracks = match self.source.search(&query, 5) {
            Ok(tracks) => tracks,
            Err(error) => {
                ctx.reply(&format!("搜索失败：{error}"));
                return;
            }
        };
        if tracks.is_empty() {
            ctx.reply(&format!("没有找到 {query}。"));
            return;
        }
        self.results = Results {
            tracks: tracks.clone(),
            expires_at: Some(Instant::now() + Duration::from_secs(120)),
        };
        let track = tracks[0].clone();
        let before = self.current.is_some();
        self.enqueue(ctx, track);
        // Only mention the other results when something started playing.
        if tracks.len() > 1 && (before || self.current.is_some()) {
            ctx.reply(&format!("还有 {} 首，!pick 换一首。", tracks.len() - 1));
        }
    }

    fn search(&mut self, ctx: &Context, command: &Invocation) {
        let query = command.args.join(" ");
        if query.trim().is_empty() {
            ctx.reply("用法：!search <关键词>");
            return;
        }
        let tracks = match self.source.search(&query, 5) {
            Ok(tracks) => tracks,
            Err(error) => {
                ctx.reply(&format!("搜索失败：{error}"));
                return;
            }
        };
        if tracks.is_empty() {
            ctx.reply(&format!("没有找到 {query}。"));
            return;
        }
        self.results = Results {
            tracks: tracks.clone(),
            expires_at: Some(Instant::now() + Duration::from_secs(120)),
        };
        let lines: Vec<String> = tracks
            .iter()
            .enumerate()
            .map(|(index, track)| {
                let duration = track
                    .duration_seconds
                    .map(|seconds| format!("{}:{:02}", seconds / 60, seconds % 60))
                    .unwrap_or_default();
                format!(
                    "{}. {}{}",
                    index + 1,
                    track.title,
                    if track.artist.is_empty() {
                        String::new()
                    } else {
                        format!(" - {}", track.artist)
                    },
                ) + &format!(" {duration}")
            })
            .collect();
        ctx.reply(&format!("{}\n回复 !pick <序号> 播放。", lines.join("\n")));
    }

    fn pick(&mut self, ctx: &Context, command: &Invocation) {
        if self.search_results_expired(Instant::now()) || self.results.tracks.is_empty() {
            ctx.reply("没有待选的搜索结果，请先 !search。");
            return;
        }
        let Some(index) = command
            .args
            .first()
            .and_then(|value| value.parse::<usize>().ok())
        else {
            ctx.reply("用法：!pick <序号>");
            return;
        };
        if index == 0 || index > self.results.tracks.len() {
            ctx.reply(&format!(
                "序号超出范围（1-{}）。",
                self.results.tracks.len()
            ));
            return;
        }
        let track = self.results.tracks[index - 1].clone();
        self.enqueue(ctx, track);
    }

    fn enqueue(&mut self, ctx: &Context, track: Track) {
        if self.pending() >= self.config.max_queue {
            ctx.reply("队列已满。");
            return;
        }
        let description = track.describe();
        let was_idle = self.current.is_none();
        self.queue.push_back(Queued { track });
        // A track that cannot start reports its own reason, so this only
        // speaks when there is something to say.
        self.start_next(ctx);
        if was_idle && self.current.is_none() {
            return;
        }
        if was_idle {
            ctx.reply(&format!("正在播放：{description}"));
        } else {
            ctx.reply(&format!("已加入队列：{description}"));
        }
    }

    fn queue(&self, ctx: &Context) {
        if self.current.is_none() && self.queue.is_empty() {
            ctx.reply("队列为空。");
            return;
        }
        let mut parts = Vec::new();
        if let Some(current) = &self.current {
            parts.push(format!("正在播放：{}", current.track.describe()));
        }
        for (index, queued) in self.queue.iter().take(10).enumerate() {
            parts.push(format!("{}. {}", index + 1, queued.track.title));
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
        let seconds = current.position / 48_000;
        let total = current
            .track
            .duration_seconds
            .map(|duration| format!("/{}s", duration))
            .unwrap_or_default();
        ctx.reply(&format!(
            "{} · {seconds}s{total}{}",
            current.track.describe(),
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
        if let Some(current) = self.current.as_mut() {
            current.stream.cancel();
        }
        self.current = None;
        ctx.session.audio_reset();
        self.start_next(ctx);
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

    fn login(&mut self, ctx: &Context, command: &Invocation) {
        let Some(mobile) = command.args.first() else {
            ctx.reply("用法：!login <手机号>");
            return;
        };
        if !mobile.chars().all(|c| c.is_ascii_digit()) || mobile.len() != 11 {
            ctx.reply("手机号格式不对。");
            return;
        }
        match self.source.request_login_code(mobile) {
            Ok(()) => {
                self.pending_mobile = Some(mobile.to_string());
                ctx.reply("验证码已发送，请用 !code <验证码> 完成登录。");
            }
            Err(error) => ctx.reply(&error),
        }
    }

    fn code(&mut self, ctx: &Context, command: &Invocation) {
        let Some(code) = command.args.first() else {
            ctx.reply("用法：!code <验证码>");
            return;
        };
        let Some(mobile) = self.pending_mobile.clone() else {
            ctx.reply("请先用 !login <手机号> 发送验证码。");
            return;
        };
        match self.source.complete_login(&mobile, code) {
            Ok(state) => {
                self.stored = StoredLogin::from_state(&state);
                if let Err(error) = login_store::save(&self.login_path, &self.stored) {
                    ctx.reply(&format!("登录成功，但保存登录态失败：{error}"));
                    return;
                }
                self.pending_mobile = None;
                ctx.reply("酷狗登录成功。");
            }
            Err(error) => ctx.reply(&error),
        }
    }

    fn logout(&mut self, ctx: &Context) {
        self.source.logout();
        self.stored = StoredLogin {
            guid: self.stored.guid.clone(),
            mid: self.stored.mid.clone(),
            dev: self.stored.dev.clone(),
            mac: self.stored.mac.clone(),
            ..StoredLogin::default()
        };
        if let Err(error) = login_store::save(&self.login_path, &self.stored) {
            ctx.reply(&format!("已退出酷狗登录，但清理登录态失败：{error}"));
            return;
        }
        self.pending_mobile = None;
        ctx.reply("已退出酷狗登录，可以用 !login 换一个账号。");
    }
}

fn now_seconds() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// The source kind a track came from, for the status line.
pub fn source_label(source: SourceKind) -> &'static str {
    source.label().unwrap_or("未知")
}

/// The failure a play attempt can end in, as a line a listener can read.
pub fn describe_play_error(error: &PlayError) -> String {
    error.to_string()
}

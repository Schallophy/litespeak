//! Liveness, identity and setup information.

use crate::command::{CommandSpec, Invocation, Scope};
use crate::permissions::Capability;
use crate::plugin::{Context, Plugin};

const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "help",
        aliases: &[],
        capability: Capability::Info,
        scope: Scope::Anywhere,
        usage: "!help [命令]",
        help: "列出命令，或显示一个命令的用法。",
    },
    CommandSpec {
        name: "ping",
        aliases: &[],
        capability: Capability::Info,
        scope: Scope::Anywhere,
        usage: "!ping",
        help: "检查 bot 是否在线，并显示连接延迟和运行时间。",
    },
    CommandSpec {
        name: "status",
        aliases: &[],
        capability: Capability::Info,
        scope: Scope::Anywhere,
        usage: "!status",
        help: "显示服务器、当前频道和运行状态。",
    },
    CommandSpec {
        name: "whoami",
        aliases: &[],
        capability: Capability::Info,
        scope: Scope::Anywhere,
        usage: "!whoami",
        help: "显示自己的角色和可用能力。",
    },
    CommandSpec {
        name: "groups",
        aliases: &[],
        capability: Capability::BotControl,
        scope: Scope::Anywhere,
        usage: "!groups",
        help: "列出服务器和频道分组的 id 与名称，用于填写权限配置。",
    },
];

pub struct InfoPlugin;

impl Plugin for InfoPlugin {
    fn name(&self) -> &'static str {
        "info"
    }

    fn commands(&self) -> &'static [CommandSpec] {
        COMMANDS
    }

    fn on_command(&mut self, ctx: &Context, command: &Invocation) {
        match command.name.as_str() {
            "help" => help(ctx, command),
            "ping" => ping(ctx),
            "status" => status(ctx),
            "whoami" => whoami(ctx, command),
            "groups" => groups(ctx),
            _ => {}
        }
    }
}

fn help(ctx: &Context, command: &Invocation) {
    if let Some(name) = command.args.first() {
        let name = name.to_ascii_lowercase();
        match ctx
            .commands
            .iter()
            .find(|spec| spec.matches(&name) && ctx.grants.has(spec.capability))
        {
            Some(spec) => ctx.reply(&format!("{} — {}", spec.usage, spec.help)),
            None => ctx.reply("没有这个命令，或当前角色不可用。"),
        }
        return;
    }

    let mut lines = Vec::new();
    for spec in ctx.commands {
        if ctx.grants.has(spec.capability) {
            lines.push(spec.usage);
        }
    }
    if lines.is_empty() {
        ctx.reply("当前没有可用命令。");
    } else {
        ctx.reply(&format!(
            "命令（前缀 {}）：{}",
            ctx.config.bot.command_prefix,
            lines.join(" · ")
        ));
    }
}

fn ping(ctx: &Context) {
    let rtt = ctx.snapshot.network.rtt_ms;
    let latency = if rtt > 0 {
        format!("{rtt} ms")
    } else {
        "延迟未知".to_string()
    };
    ctx.reply(&format!(
        "pong · {} · 运行 {}",
        latency,
        format_uptime(ctx.uptime)
    ));
}

fn status(ctx: &Context) {
    let channel = ctx
        .snapshot
        .own_channel_id
        .and_then(|id| {
            ctx.snapshot
                .channels
                .iter()
                .find(|channel| channel.id == id)
        })
        .map(|channel| channel.name.as_str())
        .unwrap_or("未加入");
    let online = ctx.snapshot.users.len();
    let server = if ctx.snapshot.server.name.is_empty() {
        "未连接"
    } else {
        ctx.snapshot.server.name.as_str()
    };
    ctx.reply(&format!(
        "{server} · 频道 {channel} · {online} 人在线 · 运行 {} · 权限 {}",
        format_uptime(ctx.uptime),
        ctx.config.permission_mode()
    ));
}

fn whoami(ctx: &Context, command: &Invocation) {
    let capabilities = ctx.grants.capabilities.names();
    let capabilities = if capabilities.is_empty() {
        "无".to_string()
    } else {
        capabilities.join(", ")
    };
    ctx.reply(&format!(
        "{} · 角色 {} · 能力 {}",
        command.caller.nickname,
        ctx.grants.role.name(),
        capabilities
    ));
}

fn groups(ctx: &Context) {
    if ctx.snapshot.server_groups.is_empty() && ctx.snapshot.channel_groups.is_empty() {
        ctx.reply("服务器没有返回分组列表（可能缺少查看权限）。");
        return;
    }
    let mut lines = Vec::new();
    for group in &ctx.snapshot.server_groups {
        lines.push(format!("server {}={}", group.id, group.name));
    }
    for group in &ctx.snapshot.channel_groups {
        lines.push(format!("channel {}={}", group.id, group.name));
    }
    ctx.reply(&format!("分组：{}", lines.join(" · ")));
}

fn format_uptime(uptime: std::time::Duration) -> String {
    let seconds = uptime.as_secs();
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3_600;
    let minutes = (seconds % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m")
    } else {
        format!("{}s", seconds % 60)
    }
}

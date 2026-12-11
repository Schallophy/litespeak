//! Moderation commands that the TeamSpeak server can actually enforce.
//!
//! There is deliberately no `!mute`: `client_input_muted` is a client-owned
//! flag. The server records and relays it but cannot set it for a peer.

use serde_json::json;

use crate::command::{CommandSpec, Invocation, Scope};
use crate::permissions::Capability;
use crate::plugin::{Context, Plugin};

const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "kick",
        aliases: &[],
        capability: Capability::Moderation,
        scope: Scope::Anywhere,
        usage: "!kick <client> [原因]",
        help: "把客户端踢出服务器。",
    },
    CommandSpec {
        name: "move",
        aliases: &[],
        capability: Capability::Moderation,
        scope: Scope::Anywhere,
        usage: "!move <client> <频道>",
        help: "把客户端移动到另一个频道。",
    },
    CommandSpec {
        name: "ban",
        aliases: &[],
        capability: Capability::Moderation,
        scope: Scope::Anywhere,
        usage: "!ban <client> [时长] [原因]",
        help: "封禁客户端；时长支持 10m、1h、1d，0 或省略为永久。",
    },
];

pub struct ModerationPlugin;

impl Plugin for ModerationPlugin {
    fn name(&self) -> &'static str {
        "moderation"
    }

    fn commands(&self) -> &'static [CommandSpec] {
        COMMANDS
    }

    fn on_command(&mut self, ctx: &Context, command: &Invocation) {
        match command.name.as_str() {
            "kick" => kick(ctx, command),
            "move" => move_client(ctx, command),
            "ban" => ban(ctx, command),
            _ => {}
        }
    }
}

fn kick(ctx: &Context, command: &Invocation) {
    let Some(target) = command.args.first() else {
        ctx.reply("用法：!kick <client> [原因]");
        return;
    };
    let target = match resolve_user(ctx, target) {
        Ok(target) => target,
        Err(error) => {
            ctx.reply(&error);
            return;
        }
    };
    let reason = command
        .args
        .iter()
        .skip(1)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    let args = json!({
        "clientId": target.id,
        "message": reason,
    });
    let error = ctx.session.exec("kick_client", &args.to_string());
    if error.is_empty() {
        ctx.reply(&format!("已踢出 {}。", target.nickname));
    } else {
        ctx.reply(&format!("踢出失败：{error}"));
    }
}

fn move_client(ctx: &Context, command: &Invocation) {
    let (Some(target), Some(channel)) = (command.args.first(), command.args.get(1)) else {
        ctx.reply("用法：!move <client> <频道>");
        return;
    };
    let target = match resolve_user(ctx, target) {
        Ok(target) => target,
        Err(error) => {
            ctx.reply(&error);
            return;
        }
    };
    let Some(channel_id) = ctx.find_channel(channel) else {
        ctx.reply("找不到目标频道。");
        return;
    };
    let args = json!({ "clientId": target.id, "channelId": channel_id });
    let error = ctx.session.exec("move_client", &args.to_string());
    if error.is_empty() {
        ctx.reply(&format!("已移动 {}。", target.nickname));
    } else {
        ctx.reply(&format!("移动失败：{error}"));
    }
}

fn ban(ctx: &Context, command: &Invocation) {
    let Some(target) = command.args.first() else {
        ctx.reply("用法：!ban <client> [时长] [原因]");
        return;
    };
    let target = match resolve_user(ctx, target) {
        Ok(target) => target,
        Err(error) => {
            ctx.reply(&error);
            return;
        }
    };
    let mut seconds = 0;
    let mut reason_start = 1;
    if let Some(value) = command.args.get(1) {
        if let Some(parsed) = parse_duration(value) {
            seconds = parsed;
            reason_start = 2;
        }
    }
    let reason = command
        .args
        .iter()
        .skip(reason_start)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    let args = json!({
        "uid": target.uid,
        "seconds": seconds,
        "reason": reason,
    });
    let error = ctx.session.exec("ban_add", &args.to_string());
    if error.is_empty() {
        ctx.reply(&format!("已封禁 {}。", target.nickname));
    } else {
        ctx.reply(&format!("封禁失败：{error}"));
    }
}

struct Target {
    id: i32,
    uid: String,
    nickname: String,
}

fn resolve_user(ctx: &Context, needle: &str) -> Result<Target, String> {
    let needle = needle.trim();
    if let Some(id) = needle.strip_prefix('#') {
        let id = id
            .parse::<i32>()
            .map_err(|_| "客户端 id 无效。".to_string())?;
        return ctx
            .snapshot
            .users
            .iter()
            .find(|user| user.id == id)
            .map(target_from)
            .ok_or_else(|| "找不到这个客户端。".to_string());
    }
    let matches: Vec<_> = ctx
        .snapshot
        .users
        .iter()
        .filter(|user| user.nickname.eq_ignore_ascii_case(needle))
        .collect();
    match matches.as_slice() {
        [] => Err("找不到这个客户端。".to_string()),
        [user] => Ok(target_from(user)),
        _ => Err("昵称不唯一，请用 #id。".to_string()),
    }
}

fn target_from(user: &litespeak_client::UserEntry) -> Target {
    Target {
        id: user.id,
        uid: user.uid.clone(),
        nickname: user.nickname.clone(),
    }
}

fn parse_duration(value: &str) -> Option<u64> {
    if value == "0" {
        return Some(0);
    }
    let (number, unit) = value.split_at(value.len().checked_sub(1)?);
    let number = number.parse::<u64>().ok()?;
    let multiplier = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3_600,
        "d" => 86_400,
        _ => return None,
    };
    number.checked_mul(multiplier)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_bounded_and_explicit() {
        assert_eq!(parse_duration("0"), Some(0));
        assert_eq!(parse_duration("10m"), Some(600));
        assert_eq!(parse_duration("2h"), Some(7_200));
        assert_eq!(parse_duration("1d"), Some(86_400));
        assert_eq!(parse_duration("10"), None);
        assert_eq!(parse_duration("m"), None);
        assert_eq!(parse_duration("18446744073709551615d"), None);
    }
}

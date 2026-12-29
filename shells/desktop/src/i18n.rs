//! Text lookups. One place to add languages later; callers use functions
//! rather than hard-coded literals.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    ZhHans,
    En,
}

impl Language {
    /// `LITESPEAK_LANG=en` selects English; anything else falls back to
    /// Simplified Chinese.
    pub fn from_env() -> Self {
        match std::env::var("LITESPEAK_LANG").ok().as_deref() {
            Some("en" | "en-US" | "en_US") => Self::En,
            _ => Self::ZhHans,
        }
    }
}

pub fn not_connected(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "未连接",
        Language::En => "Not connected",
    }
}

pub fn language_menu(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "语言",
        Language::En => "Language",
    }
}

pub fn quit_app(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "退出 LiteSpeak",
        Language::En => "Quit LiteSpeak",
    }
}

pub fn settings_menu(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "设置…",
        Language::En => "Settings…",
    }
}

pub fn settings_title(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "设置",
        Language::En => "Settings",
    }
}

/// The group that holds the language row.
pub fn settings_general(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "通用",
        Language::En => "General",
    }
}

/// The myTeamSpeak group's title.
pub fn account_group_title(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "myTeamSpeak 账号",
        Language::En => "myTeamSpeak Account",
    }
}

/// The badge beside the account group's title once signed in.
pub fn account_signed_in_badge(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "已登录",
        Language::En => "Signed in",
    }
}

/// The password field's placeholder: there is no default password.
pub fn account_required(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "必填",
        Language::En => "Required",
    }
}

/// The one-time code a two-factor account asks for.
pub fn account_otp(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "验证码",
        Language::En => "Code",
    }
}

pub fn account_otp_placeholder(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "6 位数字",
        Language::En => "6 digits",
    }
}

/// The recovery key that stands in for a lost authenticator.
pub fn account_recovery(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "恢复密钥",
        Language::En => "Recovery key",
    }
}

pub fn account_recovery_placeholder(_: Language) -> &'static str {
    "XXXX-XXXX-XXXX-XXXX"
}

/// Switches the second-factor row between the two ways in.
pub fn account_use_recovery(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "用恢复密钥",
        Language::En => "Use recovery key",
    }
}

pub fn account_use_code(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "用验证码",
        Language::En => "Use code",
    }
}

pub fn account_email(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "邮箱",
        Language::En => "Email",
    }
}

pub fn account_password(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "密码",
        Language::En => "Password",
    }
}

pub fn account_sign_in(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "登录",
        Language::En => "Sign in",
    }
}

pub fn account_sign_out(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "退出登录",
        Language::En => "Sign out",
    }
}

pub fn account_signed_out(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "未登录",
        Language::En => "Not signed in",
    }
}

pub fn account_needs_credentials(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "请输入邮箱和密码",
        Language::En => "Enter an email and password",
    }
}

pub fn language_label(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "语言",
        Language::En => "Language",
    }
}

pub fn bookmarks_title(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "书签",
        Language::En => "Bookmarks",
    }
}

pub fn open_bookmarks_menu(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "编辑书签…",
        Language::En => "Edit Bookmarks…",
    }
}

pub fn connections_menu(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "连接",
        Language::En => "Connections",
    }
}

pub fn connect_menu(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "连接…",
        Language::En => "Connect…",
    }
}

pub fn disconnect_menu(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "断开",
        Language::En => "Disconnect",
    }
}

pub fn no_connected_servers(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "无已连接服务器",
        Language::En => "No connected servers",
    }
}

pub fn create_subchannel(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "创建子频道…",
        Language::En => "Create subchannel…",
    }
}

pub fn rename_channel(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "重命名频道",
        Language::En => "Rename channel",
    }
}

pub fn rename_channel_menu(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "重命名频道…",
        Language::En => "Rename channel…",
    }
}

pub fn channel_name(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "频道名称",
        Language::En => "Channel name",
    }
}

pub fn create_top_level_channel(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "创建顶层频道",
        Language::En => "Create top-level channel",
    }
}

pub fn create_channel(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "创建频道",
        Language::En => "Create channel",
    }
}

pub fn connecting(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "连接中…",
        Language::En => "Connecting…",
    }
}

pub fn connection_failed(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "连接失败",
        Language::En => "Connect failed",
    }
}

pub fn connection_lost(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "连接中断",
        Language::En => "Connection lost",
    }
}

pub fn address_label(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "服务器地址",
        Language::En => "Server address",
    }
}

pub fn nickname_label(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "昵称",
        Language::En => "Nickname",
    }
}

pub fn password_label(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "服务器密码",
        Language::En => "Server password",
    }
}

pub fn connect_button(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "连接",
        Language::En => "Connect",
    }
}

pub fn address_required(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "请输入服务器地址",
        Language::En => "Enter a server address",
    }
}

/// The context menu's item that puts text on the clipboard.
pub fn chat_copy(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "复制",
        Language::En => "Copy",
    }
}

/// The chat scope that shows the channel this client is in.
pub fn chat_scope_channel(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "频道",
        Language::En => "Channel",
    }
}

/// The chat scope that shows the whole server.
pub fn chat_scope_server(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "服务器",
        Language::En => "Server",
    }
}

/// A poke, drawn as a line of its own.
pub fn chat_poke(language: Language, from: &str, text: &str) -> String {
    match language {
        Language::ZhHans => format!("{from} 戳了你：{text}"),
        Language::En => format!("{from} poked you: {text}"),
    }
}

/// The button that sends the message.
pub fn chat_send(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "发送",
        Language::En => "Send",
    }
}

/// The placeholder in the channel chat's box.
pub fn chat_hint_channel(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "说点什么…",
        Language::En => "Message the channel…",
    }
}

/// The placeholder in the server chat's box.
pub fn chat_hint_server(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "对整个服务器说…",
        Language::En => "Message the server…",
    }
}

/// The placeholder in the private chat's box.
pub fn chat_hint_private(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "私聊…",
        Language::En => "Message…",
    }
}

/// The title of the prompt that asks for a channel's password.
pub fn channel_password_title(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "频道密码",
        Language::En => "Channel password",
    }
}

/// The prompt that asks for a channel's password.
pub fn channel_password_prompt(language: Language, channel: &str) -> String {
    match language {
        Language::ZhHans => format!("进入「{channel}」需要密码"),
        Language::En => format!("\"{channel}\" needs a password"),
    }
}

/// The button that enters the channel.
pub fn enter_channel(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "进入",
        Language::En => "Enter",
    }
}

/// The button that gives up on entering the channel.
pub fn cancel(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "取消",
        Language::En => "Cancel",
    }
}

pub fn log_connecting(language: Language, address: &str) -> String {
    match language {
        Language::ZhHans => format!("正在连接 {address}"),
        Language::En => format!("Connecting to {address}"),
    }
}

pub fn log_connected(language: Language, name: &str, version: &str) -> String {
    match language {
        Language::ZhHans => {
            if name.is_empty() {
                "已连接".to_string()
            } else if version.is_empty() {
                format!("已连接：{name}")
            } else {
                format!("已连接：{name}（{version}）")
            }
        }
        Language::En => {
            if name.is_empty() {
                "Connected".to_string()
            } else if version.is_empty() {
                format!("Connected: {name}")
            } else {
                format!("Connected: {name} ({version})")
            }
        }
    }
}

pub fn log_disconnected(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "已断开",
        Language::En => "Disconnected",
    }
}

pub fn log_reconnecting(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "正在重连…",
        Language::En => "Reconnecting…",
    }
}

pub fn log_error(language: Language, kind: &str, message: &str) -> String {
    let label = match (language, kind) {
        (Language::ZhHans, "connect") => Some("连接失败"),
        (Language::ZhHans, "identity") => Some("身份错误"),
        (Language::ZhHans, "panic") => Some("内部错误"),
        (Language::ZhHans, "poll" | "stream") => Some("连接中断"),
        (Language::ZhHans, "kicked") => Some("你已被踢出服务器"),
        (Language::ZhHans, "banned") => Some("你已被服务器封禁"),
        (Language::ZhHans, "server_password" | "client_password" | "channel_password") => None,
        (Language::ZhHans, "client_version") => None,
        (Language::ZhHans, "audio_microphone") => Some("麦克风不可用"),
        (Language::ZhHans, "audio_speaker") => Some("扬声器不可用"),
        (Language::ZhHans, _) => Some("错误"),
        (Language::En, "connect") => Some("Connect failed"),
        (Language::En, "identity") => Some("Identity error"),
        (Language::En, "panic") => Some("Internal error"),
        (Language::En, "poll" | "stream") => Some("Connection lost"),
        (Language::En, "kicked") => Some("You were kicked from the server"),
        (Language::En, "banned") => Some("You were banned from the server"),
        (Language::En, "server_password" | "client_password" | "channel_password") => None,
        (Language::En, "client_version") => None,
        (Language::En, "audio_microphone") => Some("Microphone unavailable"),
        (Language::En, "audio_speaker") => Some("Speaker unavailable"),
        (Language::En, _) => Some("Error"),
    };

    match (label, message.is_empty()) {
        (None, false) => message.to_string(),
        (None, true) => match language {
            Language::ZhHans => "错误".to_string(),
            Language::En => "Error".to_string(),
        },
        (Some(label), false) => match language {
            Language::ZhHans => format!("{label}：{message}"),
            Language::En => format!("{label}: {message}"),
        },
        (Some(label), true) => label.to_string(),
    }
}

pub fn log_command_error(
    language: Language,
    code: i32,
    message: &str,
    missing_permission: &str,
) -> String {
    if code == 0x0f00 {
        return match language {
            Language::ZhHans => "权限密钥无效或已使用".to_string(),
            Language::En => "Privilege key is invalid or has already been used".to_string(),
        };
    }

    let label = if !missing_permission.is_empty() {
        match language {
            Language::ZhHans => "权限不足",
            Language::En => "Not permitted",
        }
    } else {
        match language {
            Language::ZhHans => "命令失败",
            Language::En => "Command failed",
        }
    };
    if message.is_empty() {
        label.to_string()
    } else if code == 0 {
        match language {
            Language::ZhHans => format!("{label}：{message}"),
            Language::En => format!("{label}: {message}"),
        }
    } else {
        match language {
            Language::ZhHans => format!("{label}（{code}）：{message}"),
            Language::En => format!("{label} ({code}): {message}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_privilege_key_has_a_clear_localized_message() {
        assert_eq!(
            log_command_error(Language::ZhHans, 0x0f00, "invalid id", ""),
            "权限密钥无效或已使用"
        );
        assert_eq!(
            log_command_error(Language::En, 0x0f00, "invalid id", ""),
            "Privilege key is invalid or has already been used"
        );
    }
}

pub fn storage_error(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "无法读取已保存的连接凭据。",
        Language::En => "Could not read saved connection credentials.",
    }
}

pub fn identity_unavailable(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "找不到可用于此服务器的同步 TeamSpeak 身份。",
        Language::En => "No synced TeamSpeak identity is available for this server.",
    }
}

pub fn connection_save_failed(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "已使用原身份发起连接，但无法保存连接资料或密码。",
        Language::En => {
            "The connection is using your identity, but the connection details or password could not be saved."
        }
    }
}

pub fn recover_message(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "发送未确认",
        Language::En => "Delivery unconfirmed",
    }
}

pub fn retry(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "重试",
        Language::En => "Retry",
    }
}

pub fn microphone_test_lost(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "麦克风测试已停止。请检查输入设备后重试。",
        Language::En => "Microphone test stopped. Check the input device and try again.",
    }
}

pub fn privilege_key_title(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "使用权限密钥",
        Language::En => "Use Privilege Key",
    }
}

pub fn privilege_key_used(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "权限密钥已兑换",
        Language::En => "Privilege key redeemed",
    }
}

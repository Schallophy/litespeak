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

pub fn language_label(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "语言",
        Language::En => "Language",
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

pub fn connection_log_title(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "连接日志",
        Language::En => "Connection log",
    }
}

/// The mark next to a member who is away.
pub fn away_label(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "离开",
        Language::En => "Away",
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
        (Language::ZhHans, "server_password" | "client_password" | "channel_password") => None,
        (Language::ZhHans, "client_version") => None,
        (Language::ZhHans, _) => Some("错误"),
        (Language::En, "connect") => Some("Connect failed"),
        (Language::En, "identity") => Some("Identity error"),
        (Language::En, "panic") => Some("Internal error"),
        (Language::En, "poll" | "stream") => Some("Connection lost"),
        (Language::En, "server_password" | "client_password" | "channel_password") => None,
        (Language::En, "client_version") => None,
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

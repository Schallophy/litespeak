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

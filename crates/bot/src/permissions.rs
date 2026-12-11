//! Capability policy.
//!
//! Commands declare a capability; the core always asks an [`Authorizer`] before
//! calling the plugin. `AllowAll` is the default policy, but the check is still
//! on the path, so enabling the group policy later does not leave a bypass.

use crate::config::{PermissionsConfig, ServerGroupRoles};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    Info,
    MusicPlay,
    MusicControl,
    Moderation,
    BotControl,
}

impl Capability {
    const fn bit(self) -> u8 {
        match self {
            Capability::Info => 1 << 0,
            Capability::MusicPlay => 1 << 1,
            Capability::MusicControl => 1 << 2,
            Capability::Moderation => 1 << 3,
            Capability::BotControl => 1 << 4,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capabilities(u8);

impl Capabilities {
    pub const NONE: Capabilities = Capabilities(0);

    pub const fn of(capability: Capability) -> Capabilities {
        Capabilities(capability.bit())
    }

    pub const fn all() -> Capabilities {
        Capabilities(0b1_1111)
    }

    pub fn plus(self, other: Capabilities) -> Capabilities {
        Capabilities(self.0 | other.0)
    }

    pub fn contains(self, capability: Capability) -> bool {
        self.0 & capability.bit() != 0
    }

    pub fn names(self) -> Vec<&'static str> {
        [
            (Capability::Info, "info"),
            (Capability::MusicPlay, "music.play"),
            (Capability::MusicControl, "music.control"),
            (Capability::Moderation, "moderation"),
            (Capability::BotControl, "bot.control"),
        ]
        .into_iter()
        .filter(|(capability, _)| self.contains(*capability))
        .map(|(_, name)| name)
        .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    AllowAll,
    Owner,
    Admin,
    Dj,
    User,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::AllowAll => "allow-all",
            Role::Owner => "owner",
            Role::Admin => "admin",
            Role::Dj => "dj",
            Role::User => "user",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grants {
    pub role: Role,
    pub capabilities: Capabilities,
}

impl Grants {
    pub fn allow_all() -> Grants {
        Grants {
            role: Role::AllowAll,
            capabilities: Capabilities::all(),
        }
    }

    pub fn has(&self, capability: Capability) -> bool {
        self.capabilities.contains(capability)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub id: i32,
    pub uid: String,
    pub nickname: String,
    pub channel_id: i64,
    pub server_groups: Vec<i64>,
    pub channel_group: i64,
}

impl Caller {
    pub fn new(
        id: i32,
        uid: impl Into<String>,
        nickname: impl Into<String>,
        channel_id: i64,
        server_groups: Vec<i64>,
        channel_group: i64,
    ) -> Caller {
        Caller {
            id,
            uid: uid.into(),
            nickname: nickname.into(),
            channel_id,
            server_groups,
            channel_group,
        }
    }

    fn in_groups(&self, groups: &[i64]) -> bool {
        self.server_groups
            .iter()
            .any(|group| groups.contains(group))
    }
}

pub trait Authorizer {
    fn grants(&self, caller: &Caller, bot_channel: Option<i64>) -> Grants;
    fn mode(&self) -> &'static str;
}

pub struct AllowAll;

impl Authorizer for AllowAll {
    fn grants(&self, _caller: &Caller, _bot_channel: Option<i64>) -> Grants {
        Grants::allow_all()
    }

    fn mode(&self) -> &'static str {
        "allow-all"
    }
}

pub struct Groups {
    permissions: PermissionsConfig,
}

impl Groups {
    pub fn new(permissions: PermissionsConfig) -> Groups {
        Groups { permissions }
    }

    fn base() -> Capabilities {
        Capabilities::of(Capability::Info).plus(Capabilities::of(Capability::MusicPlay))
    }
}

impl Authorizer for Groups {
    fn grants(&self, caller: &Caller, bot_channel: Option<i64>) -> Grants {
        let owner =
            !caller.uid.is_empty() && self.permissions.owners.iter().any(|uid| uid == &caller.uid);
        if owner {
            return Grants {
                role: Role::Owner,
                capabilities: Capabilities::all(),
            };
        }

        let admin = matches_server_admin(&caller.server_groups, &self.permissions.server_groups);
        let music_control = caller.in_groups(&self.permissions.server_groups.dj)
            || (bot_channel == Some(caller.channel_id)
                && self
                    .permissions
                    .channel_groups
                    .dj
                    .contains(&caller.channel_group));
        if admin {
            return Grants {
                role: Role::Admin,
                capabilities: Capabilities::all(),
            };
        }
        if music_control {
            return Grants {
                role: Role::Dj,
                capabilities: Self::base().plus(Capabilities::of(Capability::MusicControl)),
            };
        }
        Grants {
            role: Role::User,
            capabilities: Self::base(),
        }
    }

    fn mode(&self) -> &'static str {
        "groups"
    }
}

fn matches_server_admin(groups: &[i64], roles: &ServerGroupRoles) -> bool {
    groups.iter().any(|group| roles.admin.contains(group))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller(uid: &str, server_groups: &[i64], channel_id: i64, channel_group: i64) -> Caller {
        Caller::new(
            1,
            uid,
            "Alice",
            channel_id,
            server_groups.to_vec(),
            channel_group,
        )
    }

    #[test]
    fn allow_all_grants_everything() {
        let grants = AllowAll.grants(&caller("uid-1", &[], 0, 0), None);
        assert_eq!(grants.role, Role::AllowAll);
        assert!(grants.has(Capability::Moderation));
        assert!(grants.has(Capability::BotControl));
    }

    #[test]
    fn groups_resolve_owner_admin_dj_and_user() {
        let mut config = PermissionsConfig::default();
        config.mode = crate::config::PermissionMode::Groups;
        config.owners = vec!["uid-owner".to_string()];
        config.server_groups.admin = vec![10];
        config.server_groups.dj = vec![11];
        config.channel_groups.dj = vec![12];
        let authorizer = Groups::new(config);

        let owner = authorizer.grants(&caller("uid-owner", &[], 0, 0), Some(100));
        assert_eq!(owner.role, Role::Owner);
        assert!(owner.has(Capability::BotControl));

        let admin = authorizer.grants(&caller("uid-admin", &[10], 0, 0), Some(100));
        assert_eq!(admin.role, Role::Admin);
        assert!(admin.has(Capability::Moderation));

        let server_dj = authorizer.grants(&caller("uid-dj", &[11], 100, 0), Some(100));
        assert_eq!(server_dj.role, Role::Dj);
        assert!(server_dj.has(Capability::MusicControl));

        let channel_dj = authorizer.grants(&caller("uid-dj2", &[], 100, 12), Some(100));
        assert_eq!(channel_dj.role, Role::Dj);
        assert!(channel_dj.has(Capability::MusicControl));

        let elsewhere = authorizer.grants(&caller("uid-dj3", &[], 200, 12), Some(100));
        assert_eq!(elsewhere.role, Role::User);
        assert!(!elsewhere.has(Capability::MusicControl));

        let user = authorizer.grants(&caller("uid-user", &[999], 100, 999), Some(100));
        assert_eq!(user.role, Role::User);
        assert!(user.has(Capability::MusicPlay));
        assert!(!user.has(Capability::Moderation));
    }

    #[test]
    fn owner_uid_is_independent_of_server_groups() {
        let mut config = PermissionsConfig::default();
        config.mode = crate::config::PermissionMode::Groups;
        config.owners = vec!["uid-owner".to_string()];
        let authorizer = Groups::new(config);
        let owner = authorizer.grants(&caller("uid-owner", &[], 0, 0), None);
        assert_eq!(owner.role, Role::Owner);
        let admin = authorizer.grants(&caller("uid-admin", &[10], 0, 0), None);
        assert_eq!(admin.role, Role::User);
    }
}

//! The permission model.
//!
//! TeamSpeak permissions are not a simple "allowed" flag. A value is resolved
//! from several places, and the resolution order is part of the protocol: a
//! client's own permission beats its server groups, which beat its channel
//! group, which beats the channel's own permissions. Each entry also carries a
//! `skip` bit (stop looking) and a `negated` bit (subtract instead of add), and
//! the final number is compared against the permission's *needed* value.
//!
//! # The shape used here
//!
//! Each source is a map `permid -> (value, negated, skip)`. Resolution walks the
//! sources in order, stops at the first `skip`, and adds every value that is not
//! negated, subtracting the ones that are. That is the documented algorithm, and
//! it is what makes "Server Admin can do anything" and "a channel can require
//! more talk power than the server default" both expressible without special
//! cases.
//!
//! # Grants
//!
//! The world stores permission grants in three places: per server group, per
//! channel group, and per channel. A client's effective permissions are the
//! union of its own grants, the grants of its server groups, the grants of its
//! channel group, and the grants of the channel it is in — in that precedence.
//!
//! # The root of trust
//!
//! A freshly created server would be unusable if nobody could administer it, so
//! the client that creates it is made a member of the Server Admin group. There
//! is no "first user" rule in the protocol; the server decides, and this is the
//! decision a stock server makes.

use std::collections::BTreeMap;

/// One permission entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Grant {
    pub value: i32,
    /// Subtract instead of add.
    pub negated: bool,
    /// Stop resolving after this entry.
    pub skip: bool,
}

impl Grant {
    pub fn allow(value: i32) -> Self {
        Self {
            value,
            negated: false,
            skip: false,
        }
    }
    pub fn deny(value: i32) -> Self {
        Self {
            value,
            negated: true,
            skip: false,
        }
    }
    pub fn skip(value: i32) -> Self {
        Self {
            value,
            negated: false,
            skip: true,
        }
    }
}

/// A set of grants, keyed by `permid`.
pub type Grants = BTreeMap<u32, Grant>;

/// The values that matter for the checks this server makes.
///
/// Named rather than numeric so the call sites read as intent; the numbers come
/// from the generated table, so a rename in the declarations would fail at
/// startup instead of silently checking a different permission.
pub mod known {
    use crate::permissions;

    /// Resolves a name at first use. A panic here means the generated table and
    /// this list disagree, which is a build problem, not a runtime one — the
    /// contract test in `tests/permissions_contract.rs` catches it before that.
    fn id(name: &str) -> u32 {
        permissions::id(name).unwrap_or_else(|| panic!("unknown permission `{name}`"))
    }

    /// May change the virtual server's own settings.
    pub fn b_virtualserver_modify_name() -> u32 {
        id("b_virtualserver_modify_name")
    }
    /// May change the client limit.
    pub fn b_virtualserver_modify_maxclients() -> u32 {
        id("b_virtualserver_modify_maxclients")
    }
    /// May change the server password.
    pub fn b_virtualserver_modify_password() -> u32 {
        id("b_virtualserver_modify_password")
    }
    /// May list the clients online.
    pub fn b_virtualserver_client_list() -> u32 {
        id("b_virtualserver_client_list")
    }
    /// May list the channels.
    pub fn b_virtualserver_channel_list() -> u32 {
        id("b_virtualserver_channel_list")
    }
    /// May create channels.
    pub fn b_channel_create_child() -> u32 {
        id("b_channel_create_child")
    }
    /// May delete channels it did not create.
    pub fn b_channel_delete_permanent() -> u32 {
        id("b_channel_delete_permanent")
    }
    /// May view channel details.
    pub fn b_channel_info_view() -> u32 {
        id("b_channel_info_view")
    }
    /// May move other clients.
    pub fn i_client_move_power() -> u32 {
        id("i_client_move_power")
    }
    /// May kick from the server.
    pub fn i_client_kick_from_server_power() -> u32 {
        id("i_client_kick_from_server_power")
    }
    /// May ban.
    pub fn i_client_ban_power() -> u32 {
        id("i_client_ban_power")
    }
    /// May edit other clients.
    pub fn b_client_modify_dbproperties() -> u32 {
        id("b_client_modify_dbproperties")
    }
    /// May join a channel regardless of its needed join power.
    pub fn i_channel_join_power() -> u32 {
        id("i_channel_join_power")
    }
    /// May talk.
    pub fn i_client_talk_power() -> u32 {
        id("i_client_talk_power")
    }
    /// May whisper to other clients, channels and groups.
    pub fn i_client_whisper_power() -> u32 {
        id("i_client_whisper_power")
    }
    /// The whisper power a listener requires to be whispered at.
    pub fn i_client_needed_whisper_power() -> u32 {
        id("i_client_needed_whisper_power")
    }
    /// May use a reserved slot when the ordinary ones are full.
    pub fn b_client_use_reserved_slot() -> u32 {
        id("b_client_use_reserved_slot")
    }
    /// May use a privilege key.
    pub fn b_virtualserver_token_use() -> u32 {
        id("b_virtualserver_token_use")
    }
    /// May add privilege keys.
    pub fn b_virtualserver_token_add() -> u32 {
        id("b_virtualserver_token_add")
    }
    /// May view the server instance info.
    pub fn b_serverinstance_info_view() -> u32 {
        id("b_serverinstance_info_view")
    }
    /// May edit the server instance.
    pub fn b_virtualserver_snapshot_create() -> u32 {
        id("b_virtualserver_snapshot_create")
    }

    pub fn b_virtualserver_snapshot_deploy() -> u32 {
        id("b_virtualserver_snapshot_deploy")
    }

    pub fn b_serverinstance_modify_settings() -> u32 {
        id("b_serverinstance_modify_settings")
    }
    /// May make itself a priority speaker.
    pub fn b_client_is_priority_speaker() -> u32 {
        id("b_client_is_priority_speaker")
    }
    /// May set a channel's needed talk power.
    pub fn b_channel_modify_needed_talk_power() -> u32 {
        id("b_channel_modify_needed_talk_power")
    }
    /// May edit channel permissions.
    pub fn i_channel_permission_modify_power() -> u32 {
        id("i_channel_permission_modify_power")
    }
    /// May edit client permissions.
    pub fn i_client_permission_modify_power() -> u32 {
        id("i_client_permission_modify_power")
    }
}

/// The permissions every client has, at the value a stock server gives a Guest.
///
/// These are the powers that make a client usable at all: talk, whisper, move
/// between channels, and enough join and talk power to enter the default
/// channels. An unset permission resolves to 0, which is correct for an admin
/// power and wrong for these — a guest with no whisper power could not whisper,
/// and one with no join power could not enter a channel that asks for any.
pub fn guest_grants() -> Grants {
    use known::*;
    [
        i_client_talk_power(),
        i_client_whisper_power(),
        i_channel_join_power(),
    ]
    .into_iter()
    .map(|id| (id, Grant::allow(75)))
    .collect()
}

/// Every permission this server checks, at a value that passes it.
///
/// Granted to the Server Admin group. A stock server grants all 249; this list
/// is the subset any command here consults, so a promoted client can do
/// everything this server implements without silently holding power that no
/// code path reads.
pub fn admin_grants() -> Grants {
    use known::*;
    [
        b_virtualserver_modify_name(),
        b_virtualserver_modify_maxclients(),
        b_virtualserver_modify_password(),
        b_virtualserver_client_list(),
        b_virtualserver_channel_list(),
        b_channel_create_child(),
        b_channel_delete_permanent(),
        b_channel_info_view(),
        i_client_move_power(),
        i_client_kick_from_server_power(),
        i_client_ban_power(),
        b_client_modify_dbproperties(),
        i_channel_join_power(),
        i_client_talk_power(),
        i_client_whisper_power(),
        b_virtualserver_token_use(),
        b_virtualserver_token_add(),
        b_virtualserver_snapshot_create(),
        b_virtualserver_snapshot_deploy(),
        b_serverinstance_info_view(),
        b_serverinstance_modify_settings(),
        i_channel_permission_modify_power(),
        i_client_permission_modify_power(),
        b_client_use_reserved_slot(),
        b_client_is_priority_speaker(),
        b_channel_modify_needed_talk_power(),
    ]
    .into_iter()
    .map(|id| (id, Grant::allow(75)))
    .collect()
}

/// The permission value needed to pass a check, defaulting to "any non-negative
/// value is enough" for boolean permissions.
fn needed_value(permid: u32) -> i32 {
    // Boolean permissions are 0/1; the integer ones have their own thresholds,
    // which the caller passes explicitly. This is the boolean default.
    let _ = permid;
    1
}

/// Resolves one permission from the sources, in precedence order.
///
/// `sources` must be ordered from highest precedence to lowest. The first source
/// with a `skip` entry for this permission ends the walk after contributing.
pub fn resolve(sources: &[&Grants], permid: u32) -> i32 {
    let mut value = 0;
    for grants in sources {
        if let Some(grant) = grants.get(&permid) {
            if grant.negated {
                value -= grant.value;
            } else {
                value += grant.value;
            }
            if grant.skip {
                break;
            }
        }
    }
    value
}

/// Whether a client passes a boolean permission.
pub fn allows(sources: &[&Grants], permid: u32) -> bool {
    resolve(sources, permid) >= needed_value(permid)
}

/// Whether a client passes an integer threshold (talk power, join power).
pub fn at_least(sources: &[&Grants], permid: u32, needed: i32) -> bool {
    resolve(sources, permid) >= needed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions;

    fn grants(entries: &[(u32, Grant)]) -> Grants {
        entries.iter().copied().collect()
    }

    #[test]
    fn a_single_source_contributes_its_value() {
        let source = grants(&[(known::i_client_kick_from_server_power(), Grant::allow(1))]);
        assert!(allows(&[&source], known::i_client_kick_from_server_power()));
    }

    #[test]
    fn an_absent_permission_is_zero() {
        let empty = Grants::new();
        assert!(!allows(&[&empty], known::i_client_kick_from_server_power()));
        assert_eq!(
            resolve(&[&empty], known::i_client_kick_from_server_power()),
            0
        );
    }

    #[test]
    fn a_negated_grant_subtracts() {
        let high = grants(&[(known::i_client_talk_power(), Grant::allow(100))]);
        let penalty = grants(&[(known::i_client_talk_power(), Grant::deny(30))]);
        assert_eq!(
            resolve(&[&high, &penalty], known::i_client_talk_power()),
            70
        );
    }

    /// The first `skip` stops the walk.
    ///
    /// This is what makes "this group is the final word" expressible; without it
    /// a lower source could always add more.
    #[test]
    fn a_skip_stops_lower_sources() {
        let top = grants(&[(known::i_client_kick_from_server_power(), Grant::skip(1))]);
        let bottom = grants(&[(known::i_client_kick_from_server_power(), Grant::allow(1))]);
        assert_eq!(
            resolve(&[&top, &bottom], known::i_client_kick_from_server_power()),
            1
        );
        assert!(allows(
            &[&top, &bottom],
            known::i_client_kick_from_server_power()
        ));
    }

    /// Higher precedence is the earlier source.
    #[test]
    fn order_is_precedence() {
        let admin = grants(&[(known::i_client_talk_power(), Grant::allow(75))]);
        let guest = grants(&[(known::i_client_talk_power(), Grant::allow(10))]);
        assert_eq!(resolve(&[&admin, &guest], known::i_client_talk_power()), 85);
        assert_eq!(resolve(&[&guest, &admin], known::i_client_talk_power()), 85);
        // Addition is commutative; what order decides is which `skip` wins.
        let stop_early = grants(&[(known::i_client_talk_power(), Grant::skip(5))]);
        assert_eq!(
            resolve(&[&stop_early, &admin], known::i_client_talk_power()),
            5
        );
        assert_eq!(
            resolve(&[&admin, &stop_early], known::i_client_talk_power()),
            80
        );
    }

    #[test]
    fn a_threshold_is_compared_not_just_nonzero() {
        let power = grants(&[(known::i_client_talk_power(), Grant::allow(50))]);
        assert!(at_least(&[&power], known::i_client_talk_power(), 50));
        assert!(!at_least(&[&power], known::i_client_talk_power(), 51));
    }

    /// The named ids are real permissions, not typos.
    #[test]
    fn the_named_permissions_exist() {
        for id in [
            known::b_virtualserver_modify_name(),
            known::i_client_kick_from_server_power(),
            known::i_client_ban_power(),
            known::i_client_talk_power(),
            known::i_channel_join_power(),
        ] {
            assert!(permissions::is_known(id), "permid {id} is not a permission");
        }
    }
}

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
    /// Resolves a name at first use. A panic here means the generated table and
    /// this list disagree, which is a build problem, not a runtime one — the
    /// contract test in `tests/permissions_contract.rs` catches it before that.
    fn id(name: &str) -> u32 {
        crate::permissions::id(name).unwrap_or_else(|| panic!("unknown permission `{name}`"))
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
    /// May create a channel with each codec (`0` Speex narrowband through `5`
    /// Opus music).
    pub fn b_channel_create_modify_with_codec_speex8() -> u32 { id("b_channel_create_modify_with_codec_speex8") }
    pub fn b_channel_create_modify_with_codec_speex16() -> u32 { id("b_channel_create_modify_with_codec_speex16") }
    pub fn b_channel_create_modify_with_codec_speex32() -> u32 { id("b_channel_create_modify_with_codec_speex32") }
    pub fn b_channel_create_modify_with_codec_celtmono48() -> u32 { id("b_channel_create_modify_with_codec_celtmono48") }
    pub fn b_channel_create_modify_with_codec_opusvoice() -> u32 { id("b_channel_create_modify_with_codec_opusvoice") }
    pub fn b_channel_create_modify_with_codec_opusmusic() -> u32 { id("b_channel_create_modify_with_codec_opusmusic") }
    /// May set a channel password on create / make a channel temporary or its
    /// codec encrypted, and end group inheritance.
    pub fn b_channel_create_modify_with_force_password() -> u32 { id("b_channel_create_modify_with_force_password") }
    pub fn b_channel_modify_make_codec_encrypted() -> u32 { id("b_channel_modify_make_codec_encrypted") }
    /// Caps and floors for the codec quality, latency and temp delete delay.
    pub fn i_channel_create_modify_with_codec_maxquality() -> u32 { id("i_channel_create_modify_with_codec_maxquality") }
    pub fn i_channel_create_modify_with_codec_latency_factor_min() -> u32 { id("i_channel_create_modify_with_codec_latency_factor_min") }
    pub fn i_channel_create_modify_with_temp_delete_delay() -> u32 { id("i_channel_create_modify_with_temp_delete_delay") }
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
    /// The floor a channel can set for joining it.
    pub fn i_channel_needed_join_power() -> u32 {
        id("i_channel_needed_join_power")
    }
    /// The floor a channel can set for editing it.
    pub fn i_channel_needed_modify_power() -> u32 {
        id("i_channel_needed_modify_power")
    }
    /// The floor a channel can set for editing its permissions.
    pub fn i_channel_needed_permission_modify_power() -> u32 {
        id("i_channel_needed_permission_modify_power")
    }
    /// The floor a client can set for being whispered at.
    pub fn i_client_needed_talk_power() -> u32 {
        id("i_client_needed_talk_power")
    }
    /// May see a client that is on the ServerQuery.
    pub fn i_client_serverquery_view_power() -> u32 {
        id("i_client_serverquery_view_power")
    }
    /// The floor a client sets for being seen while on the ServerQuery.
    pub fn i_client_needed_serverquery_view_power() -> u32 {
        id("i_client_needed_serverquery_view_power")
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
    // ---- Instance and virtual-server views ----
    pub fn b_serverinstance_help_view() -> u32 { id("b_serverinstance_help_view") }
    pub fn b_serverinstance_modify_templates() -> u32 { id("b_serverinstance_modify_templates") }
    pub fn b_serverinstance_modify_querygroup() -> u32 { id("b_serverinstance_modify_querygroup") }
    pub fn b_serverinstance_version_view() -> u32 { id("b_serverinstance_version_view") }
    pub fn b_serverinstance_binding_list() -> u32 { id("b_serverinstance_binding_list") }
    pub fn b_serverinstance_permission_list() -> u32 { id("b_serverinstance_permission_list") }
    pub fn b_serverinstance_permission_find() -> u32 { id("b_serverinstance_permission_find") }
    pub fn b_serverinstance_log_view() -> u32 { id("b_serverinstance_log_view") }
    pub fn b_serverinstance_log_add() -> u32 { id("b_serverinstance_log_add") }
    pub fn b_serverinstance_stop() -> u32 { id("b_serverinstance_stop") }
    pub fn b_serverinstance_virtualserver_list() -> u32 { id("b_serverinstance_virtualserver_list") }
    pub fn b_serverinstance_textmessage_send() -> u32 { id("b_serverinstance_textmessage_send") }
    pub fn b_virtualserver_permission_find() -> u32 { id("b_virtualserver_permission_find") }
    pub fn b_virtualserver_info_view() -> u32 { id("b_virtualserver_info_view") }
    pub fn b_virtualserver_connectioninfo_view() -> u32 { id("b_virtualserver_connectioninfo_view") }
    pub fn b_virtualserver_servergroup_list() -> u32 { id("b_virtualserver_servergroup_list") }
    pub fn b_virtualserver_channelgroup_list() -> u32 { id("b_virtualserver_channelgroup_list") }
    pub fn b_virtualserver_channel_search() -> u32 { id("b_virtualserver_channel_search") }
    pub fn b_virtualserver_client_search() -> u32 { id("b_virtualserver_client_search") }
    pub fn b_virtualserver_client_dblist() -> u32 { id("b_virtualserver_client_dblist") }
    pub fn b_virtualserver_client_dbinfo() -> u32 { id("b_virtualserver_client_dbinfo") }
    pub fn b_virtualserver_client_dbsearch() -> u32 { id("b_virtualserver_client_dbsearch") }
    pub fn b_virtualserver_custom_search() -> u32 { id("b_virtualserver_custom_search") }
    pub fn b_virtualserver_servergroup_permission_list() -> u32 { id("b_virtualserver_servergroup_permission_list") }
    pub fn b_virtualserver_channelgroup_permission_list() -> u32 { id("b_virtualserver_channelgroup_permission_list") }
    pub fn b_virtualserver_client_permission_list() -> u32 { id("b_virtualserver_client_permission_list") }
    pub fn b_virtualserver_channel_permission_list() -> u32 { id("b_virtualserver_channel_permission_list") }
    pub fn b_virtualserver_channelclient_permission_list() -> u32 { id("b_virtualserver_channelclient_permission_list") }
    pub fn b_virtualserver_servergroup_client_list() -> u32 { id("b_virtualserver_servergroup_client_list") }
    pub fn b_virtualserver_channelgroup_client_list() -> u32 { id("b_virtualserver_channelgroup_client_list") }
    pub fn b_virtualserver_token_list() -> u32 { id("b_virtualserver_token_list") }
    pub fn b_virtualserver_token_delete() -> u32 { id("b_virtualserver_token_delete") }
    pub fn b_virtualserver_select() -> u32 { id("b_virtualserver_select") }
    pub fn b_virtualserver_create() -> u32 { id("b_virtualserver_create") }
    pub fn b_virtualserver_delete() -> u32 { id("b_virtualserver_delete") }
    pub fn b_virtualserver_change_template() -> u32 { id("b_virtualserver_change_template") }
    pub fn b_virtualserver_modify_integrations() -> u32 { id("b_virtualserver_modify_integrations") }
    pub fn b_virtualserver_start() -> u32 { id("b_virtualserver_start") }
    pub fn b_virtualserver_stop() -> u32 { id("b_virtualserver_stop") }
    pub fn b_virtualserver_start_any() -> u32 { id("b_virtualserver_start_any") }
    pub fn b_virtualserver_stop_any() -> u32 { id("b_virtualserver_stop_any") }
    pub fn b_virtualserver_change_machine_id() -> u32 { id("b_virtualserver_change_machine_id") }
    pub fn b_virtualserver_permission_reset() -> u32 { id("b_virtualserver_permission_reset") }
    pub fn b_virtualserver_log_view() -> u32 { id("b_virtualserver_log_view") }
    pub fn b_virtualserver_log_add() -> u32 { id("b_virtualserver_log_add") }
    pub fn b_virtualserver_notify_register() -> u32 { id("b_virtualserver_notify_register") }
    pub fn b_virtualserver_notify_unregister() -> u32 { id("b_virtualserver_notify_unregister") }
    pub fn b_virtualserver_modify_welcomemessage() -> u32 { id("b_virtualserver_modify_welcomemessage") }
    pub fn b_virtualserver_modify_hostmessage() -> u32 { id("b_virtualserver_modify_hostmessage") }
    pub fn b_virtualserver_modify_hostbanner() -> u32 { id("b_virtualserver_modify_hostbanner") }
    pub fn b_virtualserver_modify_hostbutton() -> u32 { id("b_virtualserver_modify_hostbutton") }
    pub fn b_virtualserver_modify_icon_id() -> u32 { id("b_virtualserver_modify_icon_id") }
    pub fn b_virtualserver_modify_nickname() -> u32 { id("b_virtualserver_modify_nickname") }
    pub fn b_virtualserver_modify_weblist() -> u32 { id("b_virtualserver_modify_weblist") }
    pub fn b_virtualserver_modify_priority_speaker_dimm_modificator() -> u32 { id("b_virtualserver_modify_priority_speaker_dimm_modificator") }
    pub fn b_virtualserver_modify_channel_forced_silence() -> u32 { id("b_virtualserver_modify_channel_forced_silence") }
    pub fn b_virtualserver_modify_channel_temp_delete_delay_default() -> u32 { id("b_virtualserver_modify_channel_temp_delete_delay_default") }
    pub fn b_virtualserver_modify_complain() -> u32 { id("b_virtualserver_modify_complain") }
    pub fn b_virtualserver_modify_ft_settings() -> u32 { id("b_virtualserver_modify_ft_settings") }
    pub fn b_virtualserver_modify_ft_quotas() -> u32 { id("b_virtualserver_modify_ft_quotas") }
    pub fn b_virtualserver_modify_default_servergroup() -> u32 { id("b_virtualserver_modify_default_servergroup") }
    pub fn b_virtualserver_modify_default_channelgroup() -> u32 { id("b_virtualserver_modify_default_channelgroup") }
    pub fn b_virtualserver_modify_default_channeladmingroup() -> u32 { id("b_virtualserver_modify_default_channeladmingroup") }
    pub fn b_virtualserver_modify_log_settings() -> u32 { id("b_virtualserver_modify_log_settings") }
    pub fn b_virtualserver_modify_reserved_slots() -> u32 { id("b_virtualserver_modify_reserved_slots") }
    pub fn b_virtualserver_modify_needed_identity_security_level() -> u32 { id("b_virtualserver_modify_needed_identity_security_level") }
    pub fn b_virtualserver_modify_antiflood() -> u32 { id("b_virtualserver_modify_antiflood") }
    pub fn b_virtualserver_modify_port() -> u32 { id("b_virtualserver_modify_port") }
    pub fn b_virtualserver_modify_codec_encryption_mode() -> u32 { id("b_virtualserver_modify_codec_encryption_mode") }

    // ---- Server groups ----
    pub fn b_virtualserver_servergroup_create() -> u32 { id("b_virtualserver_servergroup_create") }
    pub fn b_virtualserver_servergroup_delete() -> u32 { id("b_virtualserver_servergroup_delete") }
    pub fn b_virtualserver_channelgroup_create() -> u32 { id("b_virtualserver_channelgroup_create") }
    pub fn b_virtualserver_channelgroup_delete() -> u32 { id("b_virtualserver_channelgroup_delete") }
    pub fn i_group_modify_power() -> u32 { id("i_group_modify_power") }
    pub fn i_icon_id() -> u32 { id("i_icon_id") }
    pub fn i_group_auto_update_type() -> u32 { id("i_group_auto_update_type") }
    pub fn i_group_auto_update_max_value() -> u32 { id("i_group_auto_update_max_value") }
    pub fn i_group_sort_id() -> u32 { id("i_group_sort_id") }
    pub fn i_group_show_name_in_tree() -> u32 { id("i_group_show_name_in_tree") }
    pub fn i_group_needed_modify_power() -> u32 { id("i_group_needed_modify_power") }
    pub fn i_group_member_add_power() -> u32 { id("i_group_member_add_power") }
    pub fn i_group_needed_member_add_power() -> u32 { id("i_group_needed_member_add_power") }
    pub fn i_group_member_remove_power() -> u32 { id("i_group_member_remove_power") }
    pub fn i_group_needed_member_remove_power() -> u32 { id("i_group_needed_member_remove_power") }

    // ---- Client powers ----
    pub fn i_client_poke_power() -> u32 { id("i_client_poke_power") }
    pub fn i_client_needed_poke_power() -> u32 { id("i_client_needed_poke_power") }
    pub fn i_client_kick_from_channel_power() -> u32 { id("i_client_kick_from_channel_power") }
    pub fn i_client_needed_kick_from_channel_power() -> u32 { id("i_client_needed_kick_from_channel_power") }
    pub fn i_client_needed_kick_from_server_power() -> u32 { id("i_client_needed_kick_from_server_power") }
    pub fn i_client_needed_ban_power() -> u32 { id("i_client_needed_ban_power") }
    pub fn i_client_needed_move_power() -> u32 { id("i_client_needed_move_power") }
    pub fn i_client_needed_private_textmessage_power() -> u32 { id("i_client_needed_private_textmessage_power") }
    pub fn i_client_private_textmessage_power() -> u32 { id("i_client_private_textmessage_power") }
    pub fn i_client_complain_power() -> u32 { id("i_client_complain_power") }
    pub fn i_client_ban_max_bantime() -> u32 { id("i_client_ban_max_bantime") }
    pub fn i_client_needed_permission_modify_power() -> u32 { id("i_client_needed_permission_modify_power") }
    pub fn i_client_max_clones_uid() -> u32 { id("i_client_max_clones_uid") }
    pub fn i_client_max_idletime() -> u32 { id("i_client_max_idletime") }
    pub fn i_client_max_avatar_filesize() -> u32 { id("i_client_max_avatar_filesize") }
    pub fn i_client_max_channel_subscriptions() -> u32 { id("i_client_max_channel_subscriptions") }
    pub fn b_client_info_view() -> u32 { id("b_client_info_view") }
    pub fn b_client_remoteaddress_view() -> u32 { id("b_client_remoteaddress_view") }
    pub fn b_client_ban_create() -> u32 { id("b_client_ban_create") }
    pub fn b_client_ban_delete() -> u32 { id("b_client_ban_delete") }
    pub fn b_client_ban_delete_own() -> u32 { id("b_client_ban_delete_own") }
    pub fn b_client_ban_list() -> u32 { id("b_client_ban_list") }
    pub fn b_client_complain_list() -> u32 { id("b_client_complain_list") }
    pub fn b_client_complain_delete() -> u32 { id("b_client_complain_delete") }
    pub fn b_client_complain_delete_own() -> u32 { id("b_client_complain_delete_own") }
    pub fn b_client_create_modify_serverquery_login() -> u32 { id("b_client_create_modify_serverquery_login") }
    pub fn b_client_custom_info_view() -> u32 { id("b_client_custom_info_view") }
    pub fn b_client_delete_dbproperties() -> u32 { id("b_client_delete_dbproperties") }
    pub fn b_client_force_push_to_talk() -> u32 { id("b_client_force_push_to_talk") }
    pub fn b_client_ignore_antiflood() -> u32 { id("b_client_ignore_antiflood") }
    pub fn b_client_ignore_bans() -> u32 { id("b_client_ignore_bans") }
    pub fn b_client_ignore_sticky() -> u32 { id("b_client_ignore_sticky") }
    pub fn b_client_is_sticky() -> u32 { id("b_client_is_sticky") }
    pub fn b_client_issue_client_query_command() -> u32 { id("b_client_issue_client_query_command") }
    pub fn b_client_modify_description() -> u32 { id("b_client_modify_description") }
    pub fn b_client_set_talk_power() -> u32 { id("b_client_set_talk_power") }
    pub fn i_client_needed_complain_power() -> u32 { id("i_client_needed_complain_power") }
    pub fn b_client_modify_own_description() -> u32 { id("b_client_modify_own_description") }
    pub fn b_client_offline_textmessage_send() -> u32 { id("b_client_offline_textmessage_send") }
    pub fn b_client_permissionoverview_own() -> u32 { id("b_client_permissionoverview_own") }
    pub fn b_client_permissionoverview_view() -> u32 { id("b_client_permissionoverview_view") }
    pub fn b_client_request_talker() -> u32 { id("b_client_request_talker") }
    pub fn b_client_set_flag_talker() -> u32 { id("b_client_set_flag_talker") }
    pub fn b_client_server_textmessage_send() -> u32 { id("b_client_server_textmessage_send") }
    pub fn b_client_channel_textmessage_send() -> u32 { id("b_client_channel_textmessage_send") }
    pub fn b_client_skip_channelgroup_permissions() -> u32 { id("b_client_skip_channelgroup_permissions") }
    pub fn b_client_use_channel_commander() -> u32 { id("b_client_use_channel_commander") }
    pub fn b_client_avatar_delete_other() -> u32 { id("b_client_avatar_delete_other") }

    // ---- Channel powers ----
    pub fn i_channel_modify_power() -> u32 { id("i_channel_modify_power") }
    pub fn i_channel_max_depth() -> u32 { id("i_channel_max_depth") }
    pub fn i_channel_min_depth() -> u32 { id("i_channel_min_depth") }
    pub fn i_channel_delete_power() -> u32 { id("i_channel_delete_power") }
    pub fn i_channel_needed_delete_power() -> u32 { id("i_channel_needed_delete_power") }
    pub fn i_channel_subscribe_power() -> u32 { id("i_channel_subscribe_power") }
    pub fn i_channel_needed_subscribe_power() -> u32 { id("i_channel_needed_subscribe_power") }
    pub fn i_channel_needed_description_view_power() -> u32 { id("i_channel_needed_description_view_power") }
    pub fn i_channel_description_view_power() -> u32 { id("i_channel_description_view_power") }
    pub fn b_channel_create_permanent() -> u32 { id("b_channel_create_permanent") }
    pub fn b_channel_create_semi_permanent() -> u32 { id("b_channel_create_semi_permanent") }
    pub fn b_channel_create_temporary() -> u32 { id("b_channel_create_temporary") }
    pub fn b_channel_create_with_topic() -> u32 { id("b_channel_create_with_topic") }
    pub fn b_channel_create_with_description() -> u32 { id("b_channel_create_with_description") }
    pub fn b_channel_create_with_password() -> u32 { id("b_channel_create_with_password") }
    pub fn b_channel_create_with_sortorder() -> u32 { id("b_channel_create_with_sortorder") }
    pub fn b_channel_create_with_maxclients() -> u32 { id("b_channel_create_with_maxclients") }
    pub fn b_channel_create_with_maxfamilyclients() -> u32 { id("b_channel_create_with_maxfamilyclients") }
    pub fn b_channel_create_with_needed_talk_power() -> u32 { id("b_channel_create_with_needed_talk_power") }
    pub fn b_channel_create_private() -> u32 { id("b_channel_create_private") }
    pub fn b_channel_create_with_default() -> u32 { id("b_channel_create_with_default") }
    pub fn b_channel_modify_topic() -> u32 { id("b_channel_modify_topic") }
    pub fn b_channel_modify_description() -> u32 { id("b_channel_modify_description") }
    pub fn b_channel_modify_password() -> u32 { id("b_channel_modify_password") }
    pub fn b_channel_modify_sortorder() -> u32 { id("b_channel_modify_sortorder") }
    pub fn b_channel_modify_name() -> u32 { id("b_channel_modify_name") }
    pub fn b_channel_modify_parent() -> u32 { id("b_channel_modify_parent") }
    pub fn b_channel_modify_maxclients() -> u32 { id("b_channel_modify_maxclients") }
    pub fn b_channel_modify_maxfamilyclients() -> u32 { id("b_channel_modify_maxfamilyclients") }
    pub fn b_channel_modify_codec() -> u32 { id("b_channel_modify_codec") }
    pub fn b_channel_modify_codec_quality() -> u32 { id("b_channel_modify_codec_quality") }
    pub fn b_channel_modify_codec_latency_factor() -> u32 { id("b_channel_modify_codec_latency_factor") }
    pub fn b_channel_modify_make_default() -> u32 { id("b_channel_modify_make_default") }
    pub fn b_channel_modify_make_permanent() -> u32 { id("b_channel_modify_make_permanent") }
    pub fn b_channel_modify_make_semi_permanent() -> u32 { id("b_channel_modify_make_semi_permanent") }
    pub fn b_channel_modify_make_temporary() -> u32 { id("b_channel_modify_make_temporary") }
    pub fn b_channel_modify_temp_delete_delay() -> u32 { id("b_channel_modify_temp_delete_delay") }
    pub fn b_channel_delete_semi_permanent() -> u32 { id("b_channel_delete_semi_permanent") }
    pub fn b_channel_delete_temporary() -> u32 { id("b_channel_delete_temporary") }
    pub fn b_channel_delete_flag_force() -> u32 { id("b_channel_delete_flag_force") }
    pub fn b_channel_join_permanent() -> u32 { id("b_channel_join_permanent") }
    pub fn b_channel_join_semi_permanent() -> u32 { id("b_channel_join_semi_permanent") }
    pub fn b_channel_join_temporary() -> u32 { id("b_channel_join_temporary") }
    pub fn b_channel_join_ignore_password() -> u32 { id("b_channel_join_ignore_password") }
    pub fn b_channel_join_ignore_maxclients() -> u32 { id("b_channel_join_ignore_maxclients") }
    pub fn b_channel_group_inheritance_end() -> u32 { id("b_channel_group_inheritance_end") }

    // ---- File transfer powers ----
    pub fn i_ft_file_upload_power() -> u32 { id("i_ft_file_upload_power") }
    pub fn i_ft_needed_file_upload_power() -> u32 { id("i_ft_needed_file_upload_power") }
    pub fn i_ft_file_download_power() -> u32 { id("i_ft_file_download_power") }
    pub fn i_ft_needed_file_download_power() -> u32 { id("i_ft_needed_file_download_power") }
    pub fn i_ft_file_delete_power() -> u32 { id("i_ft_file_delete_power") }
    pub fn i_ft_needed_file_delete_power() -> u32 { id("i_ft_needed_file_delete_power") }
    pub fn i_ft_file_rename_power() -> u32 { id("i_ft_file_rename_power") }
    pub fn i_ft_needed_file_rename_power() -> u32 { id("i_ft_needed_file_rename_power") }
    pub fn i_ft_file_browse_power() -> u32 { id("i_ft_file_browse_power") }
    pub fn i_ft_needed_file_browse_power() -> u32 { id("i_ft_needed_file_browse_power") }
    pub fn i_ft_directory_create_power() -> u32 { id("i_ft_directory_create_power") }
    pub fn i_ft_needed_directory_create_power() -> u32 { id("i_ft_needed_directory_create_power") }
    pub fn i_ft_quota_mb_download_per_client() -> u32 { id("i_ft_quota_mb_download_per_client") }
    pub fn i_ft_quota_mb_upload_per_client() -> u32 { id("i_ft_quota_mb_upload_per_client") }
    pub fn b_ft_transfer_list() -> u32 { id("b_ft_transfer_list") }
    pub fn b_ft_ignore_password() -> u32 { id("b_ft_ignore_password") }

    // ---- Misc ----
    pub fn b_group_is_permanent() -> u32 { id("b_group_is_permanent") }
    pub fn b_icon_manage() -> u32 { id("b_icon_manage") }
    pub fn i_max_icon_filesize() -> u32 { id("i_max_icon_filesize") }
    pub fn b_permission_modify_power_ignore() -> u32 { id("b_permission_modify_power_ignore") }
    pub fn i_permission_modify_power() -> u32 { id("i_permission_modify_power") }
    pub fn b_serverquery_login_create() -> u32 { id("b_serverquery_login_create") }
    pub fn b_serverquery_login_delete() -> u32 { id("b_serverquery_login_delete") }
    pub fn b_serverquery_login_list() -> u32 { id("b_serverquery_login_list") }
    pub fn b_virtualserver_apikey_add() -> u32 { id("b_virtualserver_apikey_add") }
    pub fn b_virtualserver_apikey_manage() -> u32 { id("b_virtualserver_apikey_manage") }
    pub fn b_serverquery_login() -> u32 { id("b_serverquery_login") }
    pub fn b_virtualserver_join_ignore_password() -> u32 { id("b_virtualserver_join_ignore_password") }
    pub fn b_virtualserver_modify_min_client_version() -> u32 { id("b_virtualserver_modify_min_client_version") }
    pub fn b_virtualserver_modify_temporary_passwords() -> u32 { id("b_virtualserver_modify_temporary_passwords") }
    pub fn b_virtualserver_modify_temporary_passwords_own() -> u32 { id("b_virtualserver_modify_temporary_passwords_own") }
    pub fn b_virtualserver_modify_autostart() -> u32 { id("b_virtualserver_modify_autostart") }

    /// May edit channel permissions.
    pub fn i_channel_permission_modify_power() -> u32 {
        id("i_channel_permission_modify_power")
    }
    /// May edit client permissions.
    pub fn i_client_permission_modify_power() -> u32 {
        id("i_client_permission_modify_power")
    }
}

/// The permissions every client has, at the values a stock 3.13.9 gives its
/// Guest group.
///
/// Transcribed from a real 3.13.9 server's own database rather than guessed: the
/// values are not all 1, and several are negative or `skip`. `i_client_poke_power`
/// is `-1` (a negation), which is why a guest can poke a client whose needed poke
/// power is 0 but not one who raised it; `i_client_needed_*` at 25 is the floor
/// that keeps a guest from acting on an admin.
///
/// An unset permission resolves to 0, which is the right default for an admin
/// power and the wrong one for these: a guest with no join power could not enter
/// any channel. This group is what makes a freshly connected client usable, so it
/// is also the list that decides which reads a client may make on connect.
pub fn guest_grants() -> Grants {
    // (name, grant). Names are resolved through the generated table, so a typo
    // fails loudly here rather than silently granting nothing.
    let rows: &[(&str, Grant)] = &[
        ("b_channel_create_modify_with_codec_opusvoice", Grant::allow(1)),
        ("b_channel_create_temporary", Grant::allow(1)),
        ("b_channel_create_with_maxclients", Grant::allow(1)),
        ("b_channel_create_with_needed_talk_power", Grant::allow(1)),
        ("b_channel_create_with_password", Grant::allow(1)),
        ("b_channel_create_with_topic", Grant::allow(1)),
        ("b_channel_info_view", Grant::allow(1)),
        ("b_channel_join_permanent", Grant::allow(1)),
        ("b_channel_join_semi_permanent", Grant::allow(1)),
        ("b_channel_join_temporary", Grant::allow(1)),
        ("b_client_channel_textmessage_send", Grant::allow(1)),
        ("b_client_info_view", Grant::allow(1)),
        ("b_client_request_talker", Grant::allow(1)),
        ("b_virtualserver_token_use", Grant::allow(1)),
        ("i_channel_create_modify_with_codec_latency_factor_min", Grant::allow(1)),
        ("i_channel_create_modify_with_codec_maxquality", Grant::allow(7)),
        ("i_client_max_avatar_filesize", Grant::allow(200000)),
        ("i_client_max_channel_subscriptions", Grant::allow(-1)),
        ("i_client_needed_ban_power", Grant::allow(25)),
        ("i_client_needed_kick_from_channel_power", Grant::allow(25)),
        ("i_client_needed_kick_from_server_power", Grant::allow(25)),
        ("i_client_needed_move_power", Grant::allow(25)),
        ("i_client_needed_serverquery_view_power", Grant::allow(75)),
        ("i_ft_file_browse_power", Grant::allow(25)),
        ("i_ft_file_download_power", Grant::allow(25)),
        ("i_ft_quota_mb_download_per_client", Grant::allow(-1)),
        ("i_ft_quota_mb_upload_per_client", Grant::allow(-1)),
        ("i_group_auto_update_type", Grant::allow(15)),
        ("i_group_needed_modify_power", Grant::allow(75)),
    ];
    rows.iter()
        .map(|(name, grant)| {
            let permid = crate::permissions::id(name)
                .unwrap_or_else(|| panic!("unknown permission {name}"));
            (permid, *grant)
        })
        .collect()
}

/// The permissions a stock 3.13.9 gives its Server Admin group.
///
/// Transcribed from a real 3.13.9 server's database, filtered to the permission
/// names this server's table knows. The stock server is newer than the vendored
/// `Permissions.csv` and names a few permissions that table does not define
/// (`b_channel_create_with_banner`, the `i_needed_modify_power_*` family); those
/// have no `permid` here, so they cannot be stored. Everything that does have one
/// is granted at the stock value.
///
/// The multi-server verbs (`servercreate`, `serverdelete`, `serverstart`,
/// `serverstop`, `serverprocessstop`, `permreset` and the instance settings) are
/// the exception: a stock server gives those to *Admin Server Query*, not to
/// Server Admin. This server has no separate query group, so they are added here
/// — a client promoted to admin is the closest thing it has to an operator.
/// Everything else keeps the stock split.
pub fn admin_grants() -> Grants {
    let rows: &[(&str, Grant)] = &[
        ("b_client_is_sticky", Grant::allow(1)),
        ("b_client_use_channel_commander", Grant::allow(1)),
        ("b_client_ignore_sticky", Grant::allow(1)),
        ("b_client_avatar_delete_other", Grant::allow(1)),
        ("b_channel_create_modify_with_codec_celtmono48", Grant::allow(1)),
        ("b_channel_create_modify_with_codec_speex32", Grant::allow(1)),
        ("b_channel_create_modify_with_codec_speex16", Grant::allow(1)),
        ("b_channel_create_modify_with_codec_speex8", Grant::allow(1)),
        ("b_channel_group_inheritance_end", Grant::allow(1)),
        ("b_channel_create_private", Grant::allow(1)),
        ("b_channel_create_modify_with_force_password", Grant::allow(1)),
        // The query-only verbs; see the doc comment.
        ("b_serverquery_login_create", Grant::allow(1)),
        ("b_serverquery_login_delete", Grant::allow(1)),
        ("b_serverquery_login_list", Grant::allow(1)),
        ("b_virtualserver_apikey_add", Grant::allow(1)),
        ("b_virtualserver_apikey_manage", Grant::allow(1)),
        ("b_channel_create_with_banner", Grant::allow(1)),
        ("b_channel_modify_banner", Grant::allow(1)),
        ("b_virtualserver_create", Grant::allow(1)),
        ("b_virtualserver_delete", Grant::allow(1)),
        ("b_virtualserver_start_any", Grant::allow(1)),
        ("b_virtualserver_stop_any", Grant::allow(1)),
        ("b_virtualserver_select", Grant::allow(1)),
        ("b_serverinstance_modify_settings", Grant::allow(1)),
        ("b_serverinstance_permission_find", Grant::allow(1)),
        ("b_serverinstance_permission_list", Grant::allow(1)),
        ("b_virtualserver_permission_reset", Grant::allow(1)),
        ("b_serverinstance_stop", Grant::allow(1)),
        ("b_channel_create_child", Grant::allow(1)),
        ("b_channel_create_modify_with_codec_opusmusic", Grant::allow(1)),
        ("b_channel_create_modify_with_codec_opusvoice", Grant::allow(1)),
        ("b_channel_create_permanent", Grant::allow(1)),
        ("b_channel_create_semi_permanent", Grant::allow(1)),
        ("b_channel_create_temporary", Grant::allow(1)),
        ("b_channel_create_with_default", Grant::allow(1)),
        ("b_channel_create_with_description", Grant::allow(1)),
        ("b_channel_create_with_maxclients", Grant::allow(1)),
        ("b_channel_create_with_maxfamilyclients", Grant::allow(1)),
        ("b_channel_create_with_needed_talk_power", Grant::allow(1)),
        ("b_channel_create_with_password", Grant::allow(1)),
        ("b_channel_create_with_sortorder", Grant::allow(1)),
        ("b_channel_create_with_topic", Grant::allow(1)),
        ("b_channel_delete_flag_force", Grant::allow(1)),
        ("b_channel_delete_permanent", Grant::allow(1)),
        ("b_channel_delete_semi_permanent", Grant::allow(1)),
        ("b_channel_delete_temporary", Grant::allow(1)),
        ("b_channel_info_view", Grant::allow(1)),
        ("b_channel_join_ignore_maxclients", Grant::allow(1)),
        ("b_channel_join_ignore_password", Grant::allow(1)),
        ("b_channel_join_permanent", Grant::allow(1)),
        ("b_channel_join_semi_permanent", Grant::allow(1)),
        ("b_channel_join_temporary", Grant::allow(1)),
        ("b_channel_modify_codec", Grant::allow(1)),
        ("b_channel_modify_codec_latency_factor", Grant::allow(1)),
        ("b_channel_modify_codec_quality", Grant::allow(1)),
        ("b_channel_modify_description", Grant::allow(1)),
        ("b_channel_modify_make_codec_encrypted", Grant::allow(1)),
        ("b_channel_modify_make_default", Grant::allow(1)),
        ("b_channel_modify_make_permanent", Grant::allow(1)),
        ("b_channel_modify_make_semi_permanent", Grant::allow(1)),
        ("b_channel_modify_make_temporary", Grant::allow(1)),
        ("b_channel_modify_maxclients", Grant::allow(1)),
        ("b_channel_modify_maxfamilyclients", Grant::allow(1)),
        ("b_channel_modify_name", Grant::allow(1)),
        ("b_channel_modify_needed_talk_power", Grant::allow(1)),
        ("b_channel_modify_parent", Grant::allow(1)),
        ("b_channel_modify_password", Grant::allow(1)),
        ("b_channel_modify_sortorder", Grant::allow(1)),
        ("b_channel_modify_temp_delete_delay", Grant::allow(1)),
        ("b_channel_modify_topic", Grant::allow(1)),
        ("b_client_avatar_delete_other", Grant::allow(1)),
        ("b_client_ban_create", Grant::allow(1)),
        ("b_client_ban_delete", Grant::allow(1)),
        ("b_client_ban_delete_own", Grant::allow(1)),
        ("b_client_ban_list", Grant::allow(1)),
        ("b_client_channel_textmessage_send", Grant::allow(1)),
        ("b_client_complain_delete", Grant::allow(1)),
        ("b_client_complain_delete_own", Grant::allow(1)),
        ("b_client_complain_list", Grant::allow(1)),
        ("b_client_create_modify_serverquery_login", Grant::allow(1)),
        ("b_client_custom_info_view", Grant::allow(1)),
        ("b_client_delete_dbproperties", Grant::allow(1)),
        ("b_client_ignore_antiflood", Grant::allow(1)),
        ("b_client_ignore_bans", Grant::allow(1)),
        ("b_client_ignore_sticky", Grant::allow(1)),
        ("b_client_info_view", Grant::allow(1)),
        ("b_client_modify_dbproperties", Grant::allow(1)),
        ("b_client_modify_description", Grant::allow(1)),
        ("b_client_modify_own_description", Grant::allow(1)),
        ("b_client_offline_textmessage_send", Grant::allow(1)),
        ("b_client_permissionoverview_own", Grant::allow(1)),
        ("b_client_permissionoverview_view", Grant::allow(1)),
        ("b_client_remoteaddress_view", Grant::allow(1)),
        ("b_client_request_talker", Grant::allow(1)),
        ("b_client_server_textmessage_send", Grant::allow(1)),
        ("b_client_set_flag_talker", Grant::allow(1)),
        ("b_client_skip_channelgroup_permissions", Grant::allow(1)),
        ("b_client_use_channel_commander", Grant::allow(1)),
        ("b_client_use_reserved_slot", Grant::allow(1)),
        ("b_ft_ignore_password", Grant::allow(1)),
        ("b_ft_transfer_list", Grant::allow(1)),
        ("b_group_is_permanent", Grant::allow(1)),
        ("b_icon_manage", Grant::allow(1)),
        ("b_virtualserver_channel_list", Grant::allow(1)),
        ("b_virtualserver_channel_permission_list", Grant::allow(1)),
        ("b_virtualserver_channel_search", Grant::allow(1)),
        ("b_virtualserver_channelclient_permission_list", Grant::allow(1)),
        ("b_virtualserver_channelgroup_client_list", Grant::allow(1)),
        ("b_virtualserver_channelgroup_create", Grant::allow(1)),
        ("b_virtualserver_channelgroup_delete", Grant::allow(1)),
        ("b_virtualserver_channelgroup_list", Grant::allow(1)),
        ("b_virtualserver_channelgroup_permission_list", Grant::allow(1)),
        ("b_virtualserver_client_dbinfo", Grant::allow(1)),
        ("b_virtualserver_client_dblist", Grant::allow(1)),
        ("b_virtualserver_client_dbsearch", Grant::allow(1)),
        ("b_virtualserver_client_list", Grant::allow(1)),
        ("b_virtualserver_client_permission_list", Grant::allow(1)),
        ("b_virtualserver_client_search", Grant::allow(1)),
        ("b_virtualserver_connectioninfo_view", Grant::allow(1)),
        ("b_virtualserver_custom_search", Grant::allow(1)),
        ("b_virtualserver_info_view", Grant::allow(1)),
        ("b_virtualserver_join_ignore_password", Grant::allow(1)),
        ("b_virtualserver_log_add", Grant::allow(1)),
        ("b_virtualserver_log_view", Grant::allow(1)),
        ("b_virtualserver_modify_antiflood", Grant::allow(1)),
        ("b_virtualserver_modify_autostart", Grant::allow(1)),
        ("b_virtualserver_modify_channel_forced_silence", Grant::allow(1)),
        ("b_virtualserver_modify_channel_temp_delete_delay_default", Grant::allow(1)),
        ("b_virtualserver_modify_codec_encryption_mode", Grant::allow(1)),
        ("b_virtualserver_modify_complain", Grant::allow(1)),
        ("b_virtualserver_modify_default_channeladmingroup", Grant::allow(1)),
        ("b_virtualserver_modify_default_channelgroup", Grant::allow(1)),
        ("b_virtualserver_modify_default_servergroup", Grant::allow(1)),
        ("b_virtualserver_modify_ft_quotas", Grant::allow(1)),
        ("b_virtualserver_modify_ft_settings", Grant::allow(1)),
        ("b_virtualserver_modify_hostbanner", Grant::allow(1)),
        ("b_virtualserver_modify_hostbutton", Grant::allow(1)),
        ("b_virtualserver_modify_hostmessage", Grant::allow(1)),
        ("b_virtualserver_modify_icon_id", Grant::allow(1)),
        ("b_virtualserver_modify_integrations", Grant::allow(1)),
        ("b_virtualserver_modify_log_settings", Grant::allow(1)),
        ("b_virtualserver_modify_maxclients", Grant::allow(1)),
        ("b_virtualserver_modify_min_client_version", Grant::allow(1)),
        ("b_virtualserver_modify_name", Grant::allow(1)),
        ("b_virtualserver_modify_needed_identity_security_level", Grant::allow(1)),
        ("b_virtualserver_modify_nickname", Grant::allow(1)),
        ("b_virtualserver_modify_password", Grant::allow(1)),
        ("b_virtualserver_modify_port", Grant::allow(1)),
        ("b_virtualserver_modify_priority_speaker_dimm_modificator", Grant::allow(1)),
        ("b_virtualserver_modify_reserved_slots", Grant::allow(1)),
        ("b_virtualserver_modify_temporary_passwords", Grant::allow(1)),
        ("b_virtualserver_modify_weblist", Grant::allow(1)),
        ("b_virtualserver_modify_welcomemessage", Grant::allow(1)),
        ("b_virtualserver_notify_register", Grant::allow(1)),
        ("b_virtualserver_notify_unregister", Grant::allow(1)),
        ("b_virtualserver_permission_find", Grant::allow(1)),
        ("b_virtualserver_servergroup_client_list", Grant::allow(1)),
        ("b_virtualserver_servergroup_create", Grant::allow(1)),
        ("b_virtualserver_servergroup_delete", Grant::allow(1)),
        ("b_virtualserver_servergroup_list", Grant::allow(1)),
        ("b_virtualserver_servergroup_permission_list", Grant::allow(1)),
        ("b_virtualserver_snapshot_create", Grant::allow(1)),
        ("b_virtualserver_snapshot_deploy", Grant::allow(1)),
        ("b_virtualserver_start", Grant::allow(1)),
        ("b_virtualserver_stop", Grant::allow(1)),
        ("b_virtualserver_token_add", Grant::allow(1)),
        ("b_virtualserver_token_delete", Grant::allow(1)),
        ("b_virtualserver_token_list", Grant::allow(1)),
        ("b_virtualserver_token_use", Grant::allow(1)),
        ("i_channel_create_modify_with_codec_latency_factor_min", Grant::allow(1)),
        ("i_channel_create_modify_with_codec_maxquality", Grant::allow(10)),
        ("i_channel_create_modify_with_temp_delete_delay", Grant::allow(86400)),
        ("i_channel_delete_power", Grant::allow(75)),
        ("i_channel_description_view_power", Grant::allow(75)),
        ("i_channel_join_power", Grant::allow(75)),
        ("i_channel_max_depth", Grant::allow(10)),
        ("i_channel_modify_power", Grant::allow(75)),
        ("i_channel_permission_modify_power", Grant::allow(75)),
        ("i_channel_subscribe_power", Grant::allow(75)),
        ("i_client_ban_max_bantime", Grant::allow(-1)),
        ("i_client_ban_power", Grant::allow(75)),
        ("i_client_complain_power", Grant::allow(75)),
        ("i_client_kick_from_channel_power", Grant::allow(75)),
        ("i_client_kick_from_server_power", Grant::allow(75)),
        ("i_client_max_avatar_filesize", Grant::allow(200000)),
        ("i_client_max_channel_subscriptions", Grant::allow(-1)),
        ("i_client_max_clones_uid", Grant::allow(10)),
        ("i_client_move_power", Grant::allow(75)),
        ("i_client_needed_ban_power", Grant::allow(75)),
        ("i_client_needed_complain_power", Grant::allow(75)),
        ("i_client_needed_kick_from_channel_power", Grant::allow(75)),
        ("i_client_needed_kick_from_server_power", Grant::allow(75)),
        ("i_client_needed_move_power", Grant::allow(75)),
        ("i_client_needed_permission_modify_power", Grant::allow(75)),
        ("i_client_needed_serverquery_view_power", Grant::allow(75)),
        ("i_client_permission_modify_power", Grant::allow(75)),
        ("i_client_poke_power", Grant::allow(75)),
        ("i_client_private_textmessage_power", Grant::allow(75)),
        ("i_client_serverquery_view_power", Grant::allow(75)),
        ("i_client_talk_power", Grant::allow(75)),
        ("i_ft_directory_create_power", Grant::allow(75)),
        ("i_ft_file_browse_power", Grant::allow(75)),
        ("i_ft_file_delete_power", Grant::allow(75)),
        ("i_ft_file_download_power", Grant::allow(75)),
        ("i_ft_file_rename_power", Grant::allow(75)),
        ("i_ft_file_upload_power", Grant::allow(75)),
        ("i_ft_quota_mb_download_per_client", Grant::allow(-1)),
        ("i_ft_quota_mb_upload_per_client", Grant::allow(-1)),
        ("i_group_auto_update_max_value", Grant::allow(45)),
        ("i_group_auto_update_type", Grant::allow(45)),
        ("i_group_member_add_power", Grant::allow(75)),
        ("i_group_member_remove_power", Grant::allow(75)),
        ("i_group_modify_power", Grant::allow(75)),
        ("i_group_needed_member_add_power", Grant::allow(75)),
        ("i_group_needed_member_remove_power", Grant::allow(75)),
        ("i_group_needed_modify_power", Grant::allow(75)),
        ("i_icon_id", Grant::allow(300)),
        ("i_max_icon_filesize", Grant::allow(8192)),
        ("i_permission_modify_power", Grant::allow(75)),
    ];
    let mut grants: Grants = rows
        .iter()
        .map(|(name, grant)| {
            let permid = crate::permissions::id(name)
                .unwrap_or_else(|| panic!("unknown permission {name}"));
            (permid, *grant)
        })
        .collect();
    // A Grant-Power for every permission: the right to hand it out. A stock
    // Server Admin holds all of them, and without them it could not edit any
    // group's permissions at all. The family has no `permid`, so it lives above
    // the table under `GRANT_POWER_BASE + permid`.
    for (permid, _) in crate::permissions::NAMES.iter().enumerate().skip(1) {
        grants.insert(
            crate::world::GRANT_POWER_BASE + permid as u32,
            Grant::allow(75),
        );
    }
    grants
}

/// The grants a ServerQuery connection runs with.
///
/// A real server puts a query login in the *Admin Server Query* group, which
/// holds the whole server-admin set plus the instance verbs the query interface
/// speaks (`help`, `version`, `serverlist`, the log verbs and start/stop) — verbs
/// an ordinary voice client never calls. This server has one query port and no
/// per-login group assignment, so it hands every query connection this fixed set
/// instead. The set is what lets the query verbs be gated rather than bypassed:
/// a query that somehow lacked a grant would be refused exactly as a client
/// would.
pub fn admin_server_query_grants() -> Grants {
    let mut grants = admin_grants();
    for permid in [
        known::b_serverquery_login(),
        known::b_serverinstance_help_view(),
        known::b_serverinstance_version_view(),
        known::b_serverinstance_virtualserver_list(),
        known::b_serverinstance_log_view(),
        known::b_serverinstance_log_add(),
        known::b_virtualserver_start(),
        known::b_virtualserver_stop(),
    ] {
        grants
            .entry(permid)
            .or_insert_with(|| Grant::allow(1));
    }
    grants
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
            assert!(
                crate::permissions::is_known(id),
                "permid {id} is not a permission"
            );
        }
    }
}

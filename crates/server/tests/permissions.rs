//! Permission gates, membership powers and moderation.
//!
//! One binary: the files are modules, so each still owns its helpers and test
//! names are prefixed by the module that defines them.

#[path = "kick_live.rs"]
mod kick_live;
#[path = "permission_matrix.rs"]
mod permission_matrix;
#[path = "permissions_live.rs"]
mod permissions_live;
#[path = "probe_guest_reads.rs"]
mod probe_guest_reads;
#[path = "probe_power_rules.rs"]
mod probe_power_rules;
#[path = "probe_talk_power.rs"]
mod probe_talk_power;

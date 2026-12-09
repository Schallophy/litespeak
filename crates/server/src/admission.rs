//! What `clientinit` decides: whether this connection may join, and as whom.
//!
//! `clientinit` is the one packet that carries everything a server needs to
//! decide whether to let a client in: its nickname, the server password, a
//! privilege key, the channel it wants, and the myTeamSpeak proof. Everything
//! before it is anonymous; everything after it assumes the client is in.
//!
//! Keeping the decision here, instead of inline in the session loop, is what
//! makes it testable: the inputs are a parsed command and the state, and the
//! outputs are either a refusal with a TeamSpeak error code or the facts the
//! session needs to finish the join. None of it needs a socket.

use tsproto_packets::commands::{CommandItem, CommandParser};

use crate::world::State;

/// TeamSpeak error codes this decision can produce.
///
/// The numbers are the wire values from `Errors.csv`; the names are the ones the
/// client turns into a message.
pub mod error {
    /// `client_nickname` is already used by another connection.
    pub const NICKNAME_IN_USE: u32 = 0x0201;
    /// `client_too_many_clones_connected` — `i_client_max_clones_uid` reached.
    pub const CLIENT_LIMIT_REACHED: u32 = 0x0209;
    /// The server is full.
    pub const SERVER_FULL: u32 = 0x0403;
    /// The server password is wrong.
    pub const INVALID_SERVER_PASSWORD: u32 = 0x0404;
    /// The privilege key is not valid.
    pub const INVALID_PRIVILEGE_KEY: u32 = 0x0f00;
    /// The requested channel does not exist.
    pub const CHANNEL_INVALID: u32 = 0x0300;
    /// The channel password is wrong.
    pub const INVALID_CHANNEL_PASSWORD: u32 = 0x030d;
    /// The channel is at its client limit.
    pub const CHANNEL_FULL: u32 = 0x0309;
    /// The client is banned.
    pub const BANNED: u32 = 0x0d01;
    /// A required parameter is missing.
    pub const PARAMETER_MISSING: u32 = 0x0606;
    /// The client's build is below `virtualserver_min_client_version`.
    pub const VERSION_OUTDATED: u32 = 0x020a;
    /// The client's identity is below `virtualserver_needed_identity_security_level`.
    ///
    /// The `msg` of this error is the level the client has to reach; the
    /// client parses it and offers to raise its own identity.
    pub const IDENTITY_LEVEL: u32 = 0x0207;
}

/// What the client asked for in `clientinit`.
#[derive(Debug, Clone, Default)]
pub struct Request {
    /// The client's uid, from the handshake. Not part of `clientinit`; the
    /// session fills it in before calling `admit`.
    pub uid: String,
    pub nickname: String,
    /// The client's hardware id from `hwid` in `clientinit`.
    ///
    /// Only used to tell a fast reconnect (same account, same machine, another
    /// UDP source port) from a real second connection. It is not stored in the
    /// database and not reported anywhere.
    pub hwid: String,
    pub version: String,
    pub platform: String,
    /// The server password, if the client sent one.
    pub server_password: Option<String>,
    /// A privilege key, if the client sent one.
    pub token: Option<String>,
    /// The channel the client asked to land in, by name.
    pub default_channel: Option<String>,
    /// The password for that channel.
    pub channel_password: Option<String>,
    pub input_muted: bool,
    pub output_muted: bool,
    pub input_hardware: bool,
    pub output_hardware: bool,
    pub away: bool,
    pub away_message: String,
    pub description: String,
    /// The client's opaque metadata blob (`client_meta_data`). Separate from
    /// `description`: a TeamSpeak 6 client puts its account token here, and it
    /// has to go back out under that name, not as a description.
    pub meta_data: String,
    /// `client_key_offset`, the identity level the client's key has.
    pub key_offset: u64,
    /// The myTeamSpeak id, once the session has verified the account proof.
    ///
    /// `parse` never fills this: a client can put any value in
    /// `client_myteamspeak_id`, and that raw field is not evidence of anything.
    /// The session sets it after checking `authSign`.
    pub myteamspeak_id: Option<String>,
    /// The raw `client_myteamspeak_id` a client may send instead of the
    /// camelCase proof. Parsed and kept separate; never trusted for display.
    pub client_myteamspeak_id: Option<String>,
    /// `client_myteamspeak_avatar`, the account avatar the client already has.
    /// Opaque; the server only relays it.
    pub myteamspeak_avatar: Option<String>,
    /// `client_integrations` from the account.
    pub integrations: Option<String>,
    /// `client_active_integrations_info` from the account.
    pub active_integrations_info: Option<String>,
    /// The raw camelCase myTeamSpeak fields a stock client sends: the ID, the
    /// Ed25519 public key and the signature over this connection's challenge.
    pub my_teamspeak_id_raw: Option<String>,
    pub user_pub_key: Option<String>,
    pub auth_sign: Option<String>,
    pub signed_badges: Option<String>,
}

impl Request {
    /// The myTeamSpeak ID, but only when the camelCase proof verifies.
    ///
    /// `authSign` signs `SHA256("30 08 00 00 00 00" || sharedIV) ||
    /// "MyTeamSpeakID"`, so the signature is per connection and cannot be
    /// replayed. A client that sends only `client_myteamspeak_id` gets nothing
    /// here: that field is a claim, not a proof.
    pub fn verified_myteamspeak_id(&self, shared_iv: &[u8]) -> Option<String> {
        let id = self.my_teamspeak_id_raw.as_deref()?;
        let key = self.user_pub_key.as_deref()?;
        let signature = self.auth_sign.as_deref()?;
        if crate::mytsid::verify_auth_sign(shared_iv, key, signature) {
            Some(id.to_string())
        } else {
            None
        }
    }

    /// Copies the verified account fields onto the live client.
    ///
    /// The avatar and integrations are account metadata, so they travel only
    /// with an ID that `verified_myteamspeak_id` returned; an unverified
    /// request leaves every field empty.
    pub fn store_myteamspeak_fields(&self, client: &mut crate::world::Client) {
        let Some(id) = self.myteamspeak_id.as_ref() else {
            return;
        };
        client.myteamspeak_id = id.clone();
        client.myteamspeak_avatar = self.myteamspeak_avatar.clone().unwrap_or_default();
        client.integrations = self.integrations.clone().unwrap_or_default();
        client.active_integrations_info = self.active_integrations_info.clone().unwrap_or_default();
    }

    /// Reads the parts of `clientinit` this server acts on.
    ///
    /// Everything is optional except the nickname: a client that sends no
    /// hardware flags gets the documented default (device on), which is what
    /// `input_hardware`/`output_hardware` mean when absent.
    pub fn parse(content: &[u8]) -> Self {
        let (_, mut items) = CommandParser::new(content);
        let mut request = Request {
            input_hardware: true,
            output_hardware: true,
            ..Request::default()
        };
        for item in &mut items {
            let CommandItem::Argument(arg) = item else {
                continue;
            };
            let text = || arg.value().get_str().map(|s| s.into_owned()).ok();
            let flag = || matches!(arg.value().get_raw(), b"" | b"1");
            match arg.name() {
                b"client_nickname" => request.nickname = text().unwrap_or_default(),
                b"hwid" => request.hwid = text().unwrap_or_default(),
                b"client_version" => request.version = text().unwrap_or_default(),
                b"client_platform" => request.platform = text().unwrap_or_default(),
                b"client_server_password" => request.server_password = text(),
                b"client_default_token" => request.token = text().filter(|t| !t.is_empty()),
                b"client_default_channel" => {
                    request.default_channel = text().filter(|c| !c.is_empty())
                }
                b"client_default_channel_password" => {
                    request.channel_password = text().filter(|p| !p.is_empty())
                }
                b"client_input_muted" => request.input_muted = flag(),
                b"client_output_muted" => request.output_muted = flag(),
                b"client_input_hardware" => request.input_hardware = flag(),
                b"client_output_hardware" => request.output_hardware = flag(),
                b"client_away" => request.away = flag(),
                b"client_away_message" => request.away_message = text().unwrap_or_default(),
                b"client_meta_data" => request.meta_data = text().unwrap_or_default(),
                b"client_key_offset" => {
                    request.key_offset = text().and_then(|v| v.parse().ok()).unwrap_or(0)
                }
                b"client_myteamspeak_id" => {
                    request.client_myteamspeak_id = text().filter(|id| !id.is_empty())
                }
                b"client_myteamspeak_avatar" => {
                    request.myteamspeak_avatar = text().filter(|avatar| !avatar.is_empty())
                }
                b"client_integrations" => {
                    request.integrations = text().filter(|value| !value.is_empty())
                }
                b"client_active_integrations_info" => {
                    request.active_integrations_info = text().filter(|value| !value.is_empty())
                }
                b"myTeamspeakId" => {
                    request.my_teamspeak_id_raw = text().filter(|id| !id.is_empty())
                }
                b"userPubKey" => request.user_pub_key = text().filter(|key| !key.is_empty()),
                b"authSign" => request.auth_sign = text().filter(|sig| !sig.is_empty()),
                b"client_signed_badges" => request.signed_badges = text().filter(|b| !b.is_empty()),
                _ => {}
            }
        }
        request
    }
}

/// What a successful `clientinit` grants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admission {
    /// The database id this uid already had, or the one just allocated.
    pub database_id: i64,
    /// The channel the client lands in.
    pub channel: u64,
    /// The server groups it belongs to, including any a token granted.
    pub server_groups: Vec<u64>,
    pub channel_group: u64,
    /// The name the server assigned for this connection: the base when it is
    /// free, otherwise the first free `base1`, `base2`, ... Never the requested
    /// name plus another suffix.
    pub nickname: String,
    /// The token that was redeemed, if any, so the caller can drop it.
    pub redeemed_token: Option<String>,
    /// A live connection of the same account and machine this join replaces.
    ///
    /// The old session is still registered when a fast reconnect arrives on a
    /// new UDP source port. Dropping it is what keeps the base name instead of
    /// allocating a clone suffix; the caller broadcasts the left view.
    pub replaced: Option<u16>,

    /// This join claimed the empty server and made the client Server Admin.
    pub became_admin: bool,
    /// This join also received the Admin Server Query operator overlay.
    pub became_operator: bool,
}

/// The refusal, with the code the client turns into a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused(pub u32);

/// Decides whether `request` may join, and on what terms.
///
/// `is_banned` is a closure rather than a lookup so the caller can decide what a
/// ban is matched on (ip, uid, both) without this function needing the socket.
pub fn admit(
    state: &mut State,
    request: &Request,
    is_banned: impl Fn(&State) -> bool,
) -> Result<Admission, Refused> {
    if request.nickname.trim().is_empty() {
        return Err(Refused(error::PARAMETER_MISSING));
    }
    // The identity security level. A server that requires one refuses a client
    // whose key has not been improved enough, and the client raises its own
    // level from the number in the refusal.
    let needed = state.settings.needed_identity_security_level;
    if needed > 0 && request.key_offset < u64::from(needed) {
        return Err(Refused(error::IDENTITY_LEVEL));
    }
    // A client holding `b_client_ignore_bans` connects through a ban. This is
    // the "get back in" right an operator grants to a trusted uid that a ban
    // would otherwise lock out, and it is checked before the ban itself.
    // The minimum client build. `virtualserver_min_client_version` is a build
    // number, not a version string, so it is compared against the `[Build: N]`
    // the client announced. `0` means no minimum. A client that announces no
    // build is treated as build 0 and refused when a minimum is set, which is
    // what an unparseable version should not quietly pass.
    let minimum = state.settings.min_client_version;
    if minimum > 0 && build_of(&request.version) < minimum {
        return Err(Refused(error::VERSION_OUTDATED));
    }

    if is_banned(state)
        && !state.uid_allows(&request.uid, crate::perm::known::b_client_ignore_bans())
    {
        return Err(Refused(error::BANNED));
    }

    // The server password. Empty means open, which is the common case. A
    // temporary password is accepted in place of it while its window is open,
    // which is the point of the feature: a guest password that expires without
    // the operator having to rotate the real one. A client holding
    // `b_virtualserver_join_ignore_password` skips the check entirely, which is
    // how an operator keeps a service identity able to reconnect to a locked
    // server.
    if !state.password.is_empty()
        && !state.uid_allows(
            &request.uid,
            crate::perm::known::b_virtualserver_join_ignore_password(),
        )
    {
        let given = request.server_password.as_deref().unwrap_or("");
        // The client sends `base64(SHA-1(plaintext))` in `client_server_password`.
        // The stock server stores `base64(SHA-1(that + keypair))`, so the same
        // one more hash is what the comparison needs. A JSON state from an older
        // build stored the plaintext and is converted on load, so by now
        // `password` is always the salted hash.
        let matches = if state.password_hashed {
            crate::store::salted_password_hash(given, &state.keypair) == state.password
        } else {
            // Unconverted legacy value: compare the inner hash directly.
            given == state.password
        };
        // A temporary password is stored in the clear (it is a short-lived
        // guest password an operator reads off), but the client still sends
        // `base64(SHA-1(plaintext))`, so each entry is hashed for the compare.
        let temp = state.temp_password_matches(given);
        if !matches && !temp {
            return Err(Refused(error::INVALID_SERVER_PASSWORD));
        }
    }

    // A full server refuses before doing any other work, and the count includes
    // the connection asking. `virtualserver_reserved_slots` keeps a few extra
    // seats for clients holding `b_client_use_reserved_slot`: they may fill the
    // reserved seats after the ordinary ones are gone, which is what a reserved
    // slot is for.
    let capacity = state.max_clients();
    if capacity > 0 && state.clients.len() as u32 >= capacity {
        let reserved = state.settings.reserved_slots;
        let may_reserve = state.uid_allows(
            &request.uid,
            crate::perm::known::b_client_use_reserved_slot(),
        );
        if !may_reserve || state.clients.len() as u32 >= capacity.saturating_add(reserved) {
            return Err(Refused(error::SERVER_FULL));
        }
    }

    // Resolve the account-level base name before allocating. A request that
    // equals the name this account was last assigned is a reconnect: the client
    // cannot know the base when the old allocator handed it a suffix, so the
    // server looks it up. Any other request is a first join or an explicit
    // rename and becomes the new base. The policy is described in
    // `docs/server.md`; stock TeamSpeak has no base and appends the suffix to
    // the requested (possibly already suffixed) name.
    let (preferred_base, reconnect) = match state.database.get(&request.uid) {
        Some(row) if row.nickname.eq_ignore_ascii_case(&request.nickname) => (
            if row.base_nickname.is_empty() {
                request.nickname.clone()
            } else {
                row.base_nickname.clone()
            },
            true,
        ),
        _ => (request.nickname.clone(), false),
    };

    // A client may not hold more live connections than
    // `i_client_max_clones_uid`. `-1` is unlimited and `0` is the stock Guest
    // value, which a real server reads as "no limit" as well; a positive value
    // caps the clones. A connection of the same account from the same machine
    // (same non-empty hwid) is the stale session a fast reconnect replaces, not
    // an extra clone, so it does not count here.
    let max_clones = state.permission(
        0,
        state.default_channel(),
        crate::perm::known::i_client_max_clones_uid(),
    );
    if max_clones > 0 {
        let clones = state
            .clients
            .values()
            .filter(|c| {
                c.uid == request.uid
                    && !c.nickname.eq_ignore_ascii_case(&request.nickname)
                    && !(reconnect && !request.hwid.is_empty() && c.hwid == request.hwid)
            })
            .count();
        if clones as i32 >= max_clones {
            return Err(Refused(error::CLIENT_LIMIT_REACHED));
        }
    }

    // The nickname has to be unique among *live* connections, the way a stock
    // server checks it. Two clients may share a uid (the same account on two
    // machines), but not a name: the member list would be ambiguous. A first
    // join or an explicit rename that asks for a live name held by a different
    // uid is refused so the client can choose.
    //
    // A reconnect is the exception: it asks for the name this account was
    // given, and the base policy may hand it the base (or a fresh suffix) even
    // when that request is held elsewhere. The allocator below only returns a
    // name no other uid holds, so this never impersonates.
    //
    // A name that is only in the database does not count. It belongs to an
    // offline client, and a stock server lets a new identity reuse it; the
    // stored row is not a claim on the name. Reserving stored names is what
    // handed a fresh identity `name1` on its first connection and kept the
    // suffix forever.
    if !reconnect
        && state
            .clients
            .values()
            .any(|c| c.uid != request.uid && c.nickname.eq_ignore_ascii_case(&request.nickname))
    {
        return Err(Refused(error::NICKNAME_IN_USE));
    }
    let (assigned_nickname, replaced) =
        free_base_nickname(&state.clients, &preferred_base, &request.uid, &request.hwid);

    // The database row: reused by uid, so groups and the database id survive a
    // reconnect.
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let database_id = match state.database.get_mut(&request.uid) {
        Some(existing) => {
            existing.nickname = assigned_nickname.clone();
            existing.base_nickname = preferred_base.clone();
            existing.last_connected = now;
            existing.total_connections += 1;
            if !request.description.is_empty() {
                existing.description = request.description.clone();
            }
            existing.database_id
        }
        None => {
            let database_id = state.next_database_id;
            state.next_database_id += 1;
            state.database.insert(
                request.uid.clone(),
                crate::store::StoredClient {
                    database_id,
                    uid: request.uid.clone(),
                    nickname: assigned_nickname.clone(),
                    base_nickname: preferred_base.clone(),
                    description: request.description.clone(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    // The server's default groups, which `serveredit` can
                    // change. A new client joins whatever group the operator
                    // chose, not always the stock Guest one.
                    server_groups: vec![state.settings.default_server_group],
                    channel_group: state.settings.default_channel_group,
                    first_connected: now,
                    last_connected: now,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            database_id
        }
    };

    // A privilege key grants its groups once. An unknown key is refused rather
    // than ignored: silently joining as a Guest looks like the key worked.
    let redeemed = match &request.token {
        Some(token) => Some(redeem_token(state, &request.uid, token)?),
        None => None,
    };

    // Where the client lands. A named channel that does not exist falls back to
    // the default one, which is what the official server does — a stale bookmark
    // should not stop a client from joining.
    let channel = match &request.default_channel {
        Some(name) => state
            .channels
            .values()
            .find(|c| c.name == *name)
            .map(|c| c.id)
            .unwrap_or_else(|| state.default_channel()),
        None => state.default_channel(),
    };

    // A password-protected channel is the one refusal a stale bookmark must not
    // bypass: falling back to the default would silently put the client
    // somewhere else, so a wrong or missing password is refused instead.
    if let Some(target) = state.channels.get(&channel) {
        if target.has_password && request.channel_password.as_deref() != Some(&target.password) {
            return Err(Refused(error::INVALID_CHANNEL_PASSWORD));
        }
        // A channel limit is the same check on the way in as on a move; a join
        // that ignored it would be a way around the limit.
        let occupants = state
            .clients
            .values()
            .filter(|c| c.channel == channel)
            .count();
        if target.max_clients >= 0 && occupants as i64 >= target.max_clients {
            return Err(Refused(error::CHANNEL_FULL));
        }
    }

    // The first client to join an empty server becomes Server Admin. This has
    // to happen in the same transaction that created the database row, not in a
    // second step after admission: another connection could otherwise admit in
    // between, see no admin, and claim the server too.
    let became_admin = if state.has_admin() {
        false
    } else {
        state.promote_to_admin(database_id);
        true
    };
    // A migrated official database already has Server Admin rows, so the
    // fresh-server promotion above does not run. Without this, the first
    // desktop administrator can list channels but is refused every
    // Admin Server Query verb (`permissionlist` is the first one the client
    // hits). Give the first Server Admin to join this run the same per-client
    // overlay; a guest does not claim it, so a guest who happens to connect
    // first cannot take over.
    let became_operator = if state.operator_claimed() {
        became_admin
    } else {
        let is_admin = state
            .database
            .get(&request.uid)
            .map(|row| row.server_groups.contains(&state.admin_group()))
            .unwrap_or(false);
        if is_admin {
            state.grant_operator_overlay(database_id);
            true
        } else {
            false
        }
    };

    // A row can exist with no server group: an official database may list a
    // client only under a *template* group (`server_id = 0`), which the import
    // cannot map onto a live group, so the membership is dropped. Such a client
    // would otherwise join with no permissions at all and be refused
    // `channelsubscribe` (i_client_max_channel_subscriptions resolves to 0).
    // Give it the default group rather than an empty set.
    let (mut server_groups, channel_group) = state
        .database
        .get(&request.uid)
        .map(|row| {
            (
                row.server_groups.clone(),
                state.effective_channel_group(row.channel_group),
            )
        })
        .unwrap_or((
            vec![state.settings.default_server_group],
            state.settings.default_channel_group,
        ));
    if server_groups.is_empty() {
        server_groups.push(state.settings.default_server_group);
        // Persist it too, so a later save does not write the empty set back and
        // the next join does not repeat this.
        if let Some(row) = state.database.get_mut(&request.uid) {
            row.server_groups = server_groups.clone();
        }
    }

    Ok(Admission {
        database_id,
        channel,
        server_groups,
        channel_group,
        nickname: assigned_nickname,
        redeemed_token: redeemed,
        replaced,
        became_admin,
        became_operator,
    })
}

/// The first free `base`, `base1`, `base2`, ... among live clients.
///
/// Suffixes are always allocated from the account's base, never appended to the
/// requested name: a reconnect asking for `Alice1` while `Alice` is taken gets
/// `Alice2`, not `Alice11`.
///
/// A live connection of the same account and machine (same non-empty `hwid`)
/// holding the chosen name is returned as the replacement id, so the caller can
/// drop the stale session and keep that name. A client with a different or empty
/// hwid is a real clone and is skipped like any other live holder.
///
/// Only live connections count. A name that is merely stored in the database
/// belongs to an offline client and is not taken, matching a stock server; a
/// new identity may use it until someone is online with that name.
fn free_base_nickname(
    clients: &std::collections::BTreeMap<u16, crate::world::Client>,
    base: &str,
    uid: &str,
    hwid: &str,
) -> (String, Option<u16>) {
    let mut replacement = None;
    let mut my_name = |name: &str| {
        replacement = None;
        match clients
            .values()
            .find(|client| client.nickname.eq_ignore_ascii_case(name))
        {
            None => true,
            Some(client) if !hwid.is_empty() && client.uid == uid && client.hwid == hwid => {
                replacement = Some(client.id);
                true
            }
            Some(_) => false,
        }
    };
    if my_name(base) {
        return (base.to_string(), replacement);
    }
    for suffix in 1..=u32::MAX {
        let candidate = format!("{base}{suffix}");
        if my_name(&candidate) {
            return (candidate, replacement);
        }
    }
    // Practically unreachable, but a duplicate is better than a panic.
    (
        format!("{base}{}", time::OffsetDateTime::now_utc().unix_timestamp()),
        None,
    )
}

/// Redeems one privilege key for the client with `uid`.
///
/// Shared by the join path (`clientinit` carries a token) and the runtime
/// `tokenuse` command: a client that is already connected has to be able to
/// redeem a key too, and doing it through `admit` meant fabricating a join
/// request — which was refused for a missing nickname before the token was
/// ever looked at.
pub fn redeem_token(state: &mut State, uid: &str, token: &str) -> Result<String, Refused> {
    let Some(entry) = state.tokens.iter().position(|t| t.token == token) else {
        return Err(Refused(error::INVALID_PRIVILEGE_KEY));
    };
    let grant = state.tokens[entry].clone();
    if let Some(row) = state.database.get_mut(uid) {
        // A channel token grants a channel group only. Its `group` field holds
        // the channel id the token was made for, which is not a server group and
        // must not be added to `server_groups` — doing so left the row with a
        // dangling group id.
        if grant.token_type == 1 {
            if grant.channel_group != 0 {
                row.channel_group = grant.channel_group;
            }
        } else if !row.server_groups.contains(&grant.group) {
            row.server_groups.push(grant.group);
        }
    }
    // Single-use keys disappear; a key with uses left is decremented, and `0` is
    // unlimited. A recovery key has to be unlimited, or the operator burns it on
    // the first connection and is locked out again.
    match state.tokens[entry].uses_left {
        0 => {}
        1 => {
            state.tokens.remove(entry);
        }
        _ => state.tokens[entry].uses_left -= 1,
    }
    Ok(grant.token)
}

/// The build number inside a `client_version` such as
/// `"3.6.3 [Build: 1701166057]"`, or 0 when it carries none.
fn build_of(full: &str) -> u64 {
    if let Some(start) = full.find("[Build:") {
        let rest = &full[start + "[Build:".len()..];
        let end = rest.find(']').unwrap_or(rest.len());
        rest[..end].trim().parse().unwrap_or(0)
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Stored;

    fn state() -> State {
        State::from_stored(&Stored::fresh(9987))
    }

    /// An empty server that already has an administrator.
    ///
    /// Tests about passwords, bans or default groups want a guest join; on a
    /// truly empty server the first join itself claims Server Admin, which
    /// changes what the later joins in those tests are allowed to do.
    fn state_with_admin() -> State {
        let mut state = state();
        let admin_group = state.admin_group();
        let channel_group = state.settings.default_channel_group;
        state.database.insert(
            "existing-admin".into(),
            crate::store::StoredClient {
                database_id: 1,
                uid: "existing-admin".into(),
                nickname: "existing-admin".into(),
                base_nickname: "existing-admin".into(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![admin_group],
                channel_group,
                first_connected: 0,
                last_connected: 0,
                total_connections: 0,
                permissions: Vec::new(),
            },
        );
        state.next_database_id = 2;
        state
    }

    fn request(nickname: &str) -> Request {
        Request {
            uid: "uid".into(),
            nickname: nickname.into(),
            ..Request::default()
        }
    }

    /// A stored client row with just the fields the nickname tests read.
    fn stored_row(uid: &str, nickname: &str) -> crate::store::StoredClient {
        crate::store::StoredClient {
            database_id: 7,
            uid: uid.into(),
            nickname: nickname.into(),
            base_nickname: nickname.into(),
            description: String::new(),
            icon_id: 0,
            name_phonetic: String::new(),
            server_groups: vec![crate::world::GUEST_SERVER_GROUP],
            channel_group: crate::world::GUEST_CHANNEL_GROUP,
            first_connected: 0,
            last_connected: 0,
            total_connections: 1,
            permissions: Vec::new(),
        }
    }

    #[test]
    fn an_outdated_client_is_refused_by_the_minimum_version() {
        let mut state = State::from_stored(&crate::store::Stored::fresh(9987));
        // Require build 1700000000.
        state.settings.min_client_version = 1_700_000_000;
        let mut old = request("old");
        old.version = "3.5.0 [Build: 1600000000]".into();
        let refused = admit(&mut state, &old, |_| false);
        assert_eq!(
            refused.err().map(|r| r.0),
            Some(crate::admission::error::VERSION_OUTDATED),
            "an older build was not refused"
        );
        let mut new = request("new");
        new.version = "3.6.3 [Build: 1701166057]".into();
        admit(&mut state, &new, |_| false).expect("a current build is admitted");
    }

    impl State {
        /// Adds a password-protected channel, for the join tests.
        fn with_protected_channel(&mut self, name: &str, password: &str) {
            let id = self.next_channel_id();
            let mut channel = crate::world::Channel::default_channel();
            channel.id = id;
            channel.name = name.into();
            channel.is_default = false;
            channel.has_password = !password.is_empty();
            channel.password = password.into();
            self.channels.insert(id, channel);
        }
    }

    #[test]
    fn a_normal_join_is_admitted() {
        let mut state = state();
        let mut req = request("probe");
        req.uid = "uid".into();
        let admitted = admit(&mut state, &req, |_| false).expect("admitted");
        assert_eq!(admitted.nickname, "probe");
        assert_eq!(admitted.channel, crate::world::DEFAULT_CHANNEL);
        assert_eq!(admitted.database_id, 1);
    }

    /// Only the first join on an empty server claims Server Admin. If two
    /// joins could both see no admin and promote themselves, every early
    /// client would be an administrator.
    #[test]
    fn only_the_first_admission_claims_the_server() {
        let mut state = state();
        let mut first = request("first");
        first.uid = "first".into();
        let admitted = admit(&mut state, &first, |_| false).expect("first joins");
        let admin_group = state.admin_group();
        assert!(admitted.became_admin);
        assert!(admitted.server_groups.contains(&admin_group));

        let mut second = request("second");
        second.uid = "second".into();
        let admitted = admit(&mut state, &second, |_| false).expect("second joins");
        assert!(!admitted.became_admin);
        assert!(!admitted.server_groups.contains(&admin_group));
    }

    /// A migrated official database already has Server Admin rows, so the
    /// fresh-server promotion does not run. The first administrator to join
    /// this run still needs the Admin Server Query overlay, or the desktop
    /// client is refused `permissionlist` and other instance verbs.
    #[test]
    fn the_first_admin_after_import_gets_the_operator_overlay() {
        let mut state = state_with_admin();
        let admin_group = state.admin_group();
        state.settings.default_server_group = admin_group;

        let mut req = request("operator");
        req.uid = "operator".into();
        let admitted = admit(&mut state, &req, |_| false).expect("the admin joins");
        assert!(!admitted.became_admin, "the database already had an admin");
        assert!(admitted.became_operator);

        let permid = crate::permissions::id("b_serverinstance_permission_list")
            .expect("the permission exists");
        let row = state.database.get("operator").expect("the row was created");
        assert!(
            row.permissions.iter().any(|(id, _, _, _)| *id == permid),
            "the operator overlay was not written to the client row"
        );
    }

    /// An imported row can have channel group 0: the official database leaves
    /// the default channel's group implicit. The client still expects the
    /// server's default channel group, or it draws its placeholders.
    #[test]
    fn a_zero_channel_group_uses_the_default_channel_group() {
        let mut state = state_with_admin();
        state.settings.default_channel_group = 202;
        state
            .database
            .get_mut("existing-admin")
            .expect("the fixture row")
            .channel_group = 0;

        let mut req = request("existing-admin");
        req.uid = "existing-admin".into();
        let admitted = admit(&mut state, &req, |_| false).expect("the admin joins");
        assert_eq!(admitted.channel_group, 202);
    }

    /// A nickname that is only in the database is not taken.
    ///
    /// Stock TS3 checks live clients, so a fresh identity may reuse the name
    /// an offline client still has on file. Reserving stored names gave every
    /// new identity a `name1` on its first connection.
    #[test]
    fn a_stored_nickname_does_not_block_a_new_client() {
        let mut state = state();
        state
            .database
            .insert("other".into(), stored_row("other", "probe"));

        let mut req = request("probe");
        req.uid = "uid".into();
        let admitted = admit(&mut state, &req, |_| false).expect("the new client joins");
        assert_eq!(
            admitted.nickname, "probe",
            "an offline row is not a claim on the name"
        );
    }

    /// A clone skips live names only; a suffix that is merely stored is free.
    #[test]
    fn a_clone_skips_only_live_names() {
        let mut state = state();
        state
            .database
            .insert("other".into(), stored_row("other", "probe1"));

        let mut req = request("probe");
        req.uid = "uid".into();
        admit(&mut state, &req, |_| false).expect("first");
        state.add_client("uid".into(), "probe".into(), String::new(), String::new());

        let clone = admit(&mut state, &req, |_| false).expect("the clone joins");
        assert_eq!(
            clone.nickname, "probe1",
            "a stored suffix is not a live claim"
        );
    }

    /// The same account on a second machine gets the next suffix, the way a
    /// stock server does. The client's own stored row does not block the name:
    /// the second machine is a clone, not the first one.
    #[test]
    fn a_clone_gets_the_next_suffix() {
        let mut state = state();
        let mut req = request("probe");
        req.uid = "uid".into();
        admit(&mut state, &req, |_| false).expect("first");
        state.add_client("uid".into(), "probe".into(), String::new(), String::new());

        let second = admit(&mut state, &req, |_| false).expect("the clone joins");
        assert_eq!(second.nickname, "probe1");
    }

    /// The whole sequence the base policy produces.
    ///
    /// The first client gets `probe`. A clone of the same account gets
    /// `probe1`. Both connections leave. The client reconnects with the name it
    /// was given, and the server prefers the stored base `probe` again — no
    /// `probe11`, no `probe111`.
    #[test]
    fn the_nickname_sequence_matches_a_stock_server() {
        let mut state = state();
        let mut req = request("probe");
        req.uid = "uid".into();
        let first = admit(&mut state, &req, |_| false).expect("first");
        assert_eq!(first.nickname, "probe");
        let (first_id, _) =
            state.add_client("uid".into(), "probe".into(), String::new(), String::new());

        // The clone asks for the same name and is given the next suffix.
        let clone = admit(&mut state, &req, |_| false).expect("the clone");
        assert_eq!(clone.nickname, "probe1");
        let (clone_id, _) =
            state.add_client("uid".into(), "probe1".into(), String::new(), String::new());

        // Both connections leave; the client returns with the name it was given.
        state.clients.remove(&clone_id);
        state.clients.remove(&first_id);
        let mut back = request("probe1");
        back.uid = "uid".into();
        let again = admit(&mut state, &back, |_| false).expect("the return");
        assert_eq!(
            again.nickname, "probe",
            "the reconnect should prefer the free base, not the assigned suffix"
        );
    }

    /// A reconnect with the stored base free takes the base.
    ///
    /// This is the account that was assigned `Alice1` while `Alice`
    /// was held. Its old connection is gone, so the next reconnect gets the
    /// base back.
    #[test]
    fn a_reconnect_prefers_the_free_base() {
        let mut state = state();
        state
            .database
            .insert("uid".into(), stored_row("uid", "Alice1"));
        state
            .database
            .get_mut("uid")
            .expect("the row")
            .base_nickname = "Alice".into();

        let mut req = request("Alice1");
        req.uid = "uid".into();
        let admitted = admit(&mut state, &req, |_| false).expect("the client returns");
        assert_eq!(
            admitted.nickname, "Alice",
            "a free base must win over the assigned suffixed name"
        );
        let row = state.database.get("uid").expect("row");
        assert_eq!(row.nickname, "Alice");
        assert_eq!(row.base_nickname, "Alice", "the base changed");
    }

    /// A reconnect with the base held allocates `base1`, `base2` from the base,
    /// never another suffix on the assigned name.
    #[test]
    fn a_reconnect_allocates_from_the_base_not_the_assigned_name() {
        let mut state = state();
        state
            .database
            .insert("uid".into(), stored_row("uid", "Alice1"));
        state
            .database
            .get_mut("uid")
            .expect("the row")
            .base_nickname = "Alice".into();
        state.add_client(
            "other".into(),
            "Alice".into(),
            String::new(),
            String::new(),
        );
        state.add_client(
            "other2".into(),
            "Alice1".into(),
            String::new(),
            String::new(),
        );

        let mut req = request("Alice1");
        req.uid = "uid".into();
        let admitted = admit(&mut state, &req, |_| false).expect("the client returns");
        assert_eq!(
            admitted.nickname, "Alice2",
            "the allocator appended to the assigned name instead of the base"
        );
        assert_ne!(admitted.nickname, "Alice11");
        let row = state.database.get("uid").expect("row");
        assert_eq!(
            row.base_nickname, "Alice",
            "a reconnect must keep the stored base"
        );
    }

    /// A request that differs from the assigned name is a rename, and the
    /// requested name becomes the account's new base.
    #[test]
    fn a_genuine_rename_updates_the_base() {
        let mut state = state();
        state
            .database
            .insert("uid".into(), stored_row("uid", "probe1"));
        state
            .database
            .get_mut("uid")
            .expect("the row")
            .base_nickname = "probe".into();

        let mut req = request("Renamed");
        req.uid = "uid".into();
        let admitted = admit(&mut state, &req, |_| false).expect("the rename joins");
        assert_eq!(admitted.nickname, "Renamed");
        let row = state.database.get("uid").expect("row");
        assert_eq!(row.nickname, "Renamed");
        assert_eq!(
            row.base_nickname, "Renamed",
            "a rename must replace the stored base"
        );
    }

    /// A fast reconnect from the same machine replaces the stale session and
    /// keeps the base instead of allocating a clone suffix.
    #[test]
    fn a_same_hwid_reconnect_replaces_the_stale_session() {
        let mut state = state();
        state
            .database
            .insert("uid".into(), stored_row("uid", "Alice1"));
        state
            .database
            .get_mut("uid")
            .expect("the row")
            .base_nickname = "Alice".into();
        let (old_id, _) = state.add_client(
            "uid".into(),
            "Alice".into(),
            String::new(),
            String::new(),
        );
        state.clients.get_mut(&old_id).expect("old client").hwid = "same-machine".into();

        let mut req = request("Alice1");
        req.uid = "uid".into();
        req.hwid = "same-machine".into();
        let admitted = admit(&mut state, &req, |_| false).expect("the reconnect joins");
        assert_eq!(admitted.nickname, "Alice");
        assert_eq!(
            admitted.replaced,
            Some(old_id),
            "the stale same-hwid session was not replaced"
        );
    }

    /// A different hardware id is a real clone: it suffixes and the old session
    /// stays online.
    #[test]
    fn a_different_hwid_still_suffixes() {
        let mut state = state();
        state
            .database
            .insert("uid".into(), stored_row("uid", "Alice1"));
        state
            .database
            .get_mut("uid")
            .expect("the row")
            .base_nickname = "Alice".into();
        let (old_id, _) = state.add_client(
            "uid".into(),
            "Alice".into(),
            String::new(),
            String::new(),
        );
        state.clients.get_mut(&old_id).expect("old client").hwid = "other-machine".into();

        let mut req = request("Alice1");
        req.uid = "uid".into();
        req.hwid = "this-machine".into();
        let admitted = admit(&mut state, &req, |_| false).expect("the clone joins");
        assert_eq!(
            admitted.nickname, "Alice1",
            "a different hwid must be treated as a clone"
        );
        assert_eq!(
            admitted.replaced, None,
            "the clone replaced the old session"
        );
    }

    /// The production sequence: `Alice`, then `Alice1`, then a
    /// reconnect once the base is free takes `Alice` again.
    #[test]
    fn schallophy_sequence_returns_to_the_base() {
        let mut state = state();
        let mut first = request("Alice");
        first.uid = "uid".into();
        let admitted = admit(&mut state, &first, |_| false).expect("the first join");
        assert_eq!(admitted.nickname, "Alice");
        let (first_id, _) = state.add_client(
            "uid".into(),
            "Alice".into(),
            String::new(),
            String::new(),
        );

        let clone = admit(&mut state, &first, |_| false).expect("the clone joins");
        assert_eq!(clone.nickname, "Alice1");
        let (clone_id, _) = state.add_client(
            "uid".into(),
            "Alice1".into(),
            String::new(),
            String::new(),
        );

        state.clients.remove(&clone_id);
        state.clients.remove(&first_id);
        let mut back = request("Alice1");
        back.uid = "uid".into();
        let admitted = admit(&mut state, &back, |_| false).expect("the reconnect");
        assert_eq!(admitted.nickname, "Alice");
    }

    /// A reconnect whose base is held by another uid allocates a free suffix
    /// from the base instead of taking the other client's name.
    #[test]
    fn a_base_held_by_another_uid_is_not_impersonated() {
        let mut state = state();
        state
            .database
            .insert("uid".into(), stored_row("uid", "Alice1"));
        state
            .database
            .get_mut("uid")
            .expect("the row")
            .base_nickname = "Alice".into();
        state.add_client(
            "other".into(),
            "Alice".into(),
            String::new(),
            String::new(),
        );

        let mut req = request("Alice1");
        req.uid = "uid".into();
        let admitted = admit(&mut state, &req, |_| false).expect("the client returns");
        assert_eq!(admitted.nickname, "Alice1");
        let other = state
            .clients
            .values()
            .find(|client| client.uid == "other")
            .expect("the other client");
        assert_eq!(
            other.nickname, "Alice",
            "the reconnect took another uid's name"
        );
    }

    /// Only one administrator per process is chosen. Otherwise every Server
    /// Admin who reconnects would accumulate instance-level verbs.
    #[test]
    fn a_second_admin_does_not_get_the_operator_overlay() {
        let mut state = state_with_admin();
        let admin_group = state.admin_group();
        state.settings.default_server_group = admin_group;

        let mut first = request("first-admin");
        first.uid = "first-admin".into();
        admit(&mut state, &first, |_| false).expect("the first admin joins");

        let mut second = request("second-admin");
        second.uid = "second-admin".into();
        let admitted = admit(&mut state, &second, |_| false).expect("the second admin joins");
        assert!(!admitted.became_operator);
        let permid = crate::permissions::id("b_serverinstance_permission_list")
            .expect("the permission exists");
        let row = state
            .database
            .get("second-admin")
            .expect("the row was created");
        assert!(
            !row.permissions.iter().any(|(id, _, _, _)| *id == permid),
            "the second admin received the overlay"
        );
    }

    /// A guest who connects before an administrator must not claim the
    /// operator slot.
    #[test]
    fn a_guest_does_not_claim_the_operator_overlay() {
        let mut state = state_with_admin();
        assert!(!state.operator_claimed());

        let mut guest = request("guest");
        guest.uid = "guest".into();
        let admitted = admit(&mut state, &guest, |_| false).expect("the guest joins");
        assert!(!admitted.became_operator);
        assert!(
            !state.operator_claimed(),
            "a guest claimed the operator slot"
        );

        let admin_group = state.admin_group();
        state.settings.default_server_group = admin_group;
        let mut admin = request("admin");
        admin.uid = "admin".into();
        let admitted = admit(&mut state, &admin, |_| false).expect("the admin joins");
        assert!(
            admitted.became_operator,
            "the admin did not get the overlay"
        );
    }

    #[test]
    fn a_second_client_with_the_same_nickname_is_refused() {
        let mut state = state();
        let mut first = request("probe");
        first.uid = "a".into();
        admit(&mut state, &first, |_| false).expect("first");
        state.add_client("a".into(), "probe".into(), String::new(), String::new());

        let mut second = request("probe");
        second.uid = "b".into();
        assert_eq!(
            admit(&mut state, &second, |_| false),
            Err(Refused(error::NICKNAME_IN_USE))
        );
    }

    /// The same account on a second machine is a clone, not a reconnect: the
    /// server refuses the duplicate name and lets the client retry as
    /// `name1`, rather than dropping the first connection.
    #[test]
    fn a_second_connection_with_the_same_uid_gets_a_suffix() {
        let mut state = state();
        let mut req = request("probe");
        req.uid = "uid".into();
        admit(&mut state, &req, |_| false).expect("first");
        state.add_client("uid".into(), "probe".into(), String::new(), String::new());

        let second = admit(&mut state, &req, |_| false).expect("the clone joins");
        assert_eq!(second.nickname, "probe1");
    }

    /// The suffix skips names other users already hold.
    #[test]
    fn a_suffix_skips_a_taken_name() {
        let mut state = state();
        let mut req = request("probe");
        req.uid = "uid".into();
        admit(&mut state, &req, |_| false).expect("first");
        state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        state.add_client(
            "other".into(),
            "probe1".into(),
            String::new(),
            String::new(),
        );

        let second = admit(&mut state, &req, |_| false).expect("the clone joins");
        assert_eq!(second.nickname, "probe2");
    }

    /// Once the base name is free, the next connection gets it again; the
    /// suffix is not a permanently increasing counter.
    #[test]
    fn a_free_base_name_is_reused() {
        let mut state = state();
        let mut req = request("probe");
        req.uid = "uid".into();
        admit(&mut state, &req, |_| false).expect("first");
        let (base_id, _) =
            state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        let (clone_id, _) =
            state.add_client("uid".into(), "probe1".into(), String::new(), String::new());
        state.clients.remove(&base_id);
        state.clients.remove(&clone_id);
        state.add_client(
            "other".into(),
            "probe2".into(),
            String::new(),
            String::new(),
        );

        let second = admit(&mut state, &req, |_| false).expect("the clone joins");
        assert_eq!(second.nickname, "probe");
    }

    #[test]
    fn a_wrong_server_password_is_refused() {
        let mut state = state();
        // `state.password` holds the official salted hash and a client sends the
        // inner `base64(SHA-1(plaintext))`, so the fixture builds both the way
        // the join does.
        let inner = crate::store::password_hash("secret");
        state.password = crate::store::salted_password_hash(&inner, &state.keypair);
        state.password_hashed = true;
        let mut req = request("probe");
        req.uid = "uid".into();
        assert_eq!(
            admit(&mut state, &req, |_| false),
            Err(Refused(error::INVALID_SERVER_PASSWORD))
        );

        req.server_password = Some(inner.clone());
        admit(&mut state, &req, |_| false).expect("the right password is accepted");
    }

    /// The stock server stores `base64(SHA-1(base64(SHA-1(plaintext)) + keypair))`.
    /// The client sends only the inner hash, so the check appends the keypair and
    /// hashes once more. The vector below is a synthetic fixture: with
    /// its keypair, `testpass` stores as `hu3ib5yDpIMK1jX0Fc5esry4EwA=`.
    #[test]
    fn the_server_password_matches_the_official_salted_hash() {
        const KEYPAIR: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4vMDEyMzQ1Njc4OTo7PD0+P0BBQkNERUZHSElKS0xNTk9QUVJTVFVWV1hZWltcXV5fYGFiY2RlZmdoaWprbG1ub3BxcnN0dXZ3eHl6e3x9fn8=";
        let inner = crate::store::password_hash("testpass");
        assert_eq!(
            crate::store::salted_password_hash(&inner, KEYPAIR),
            "hu3ib5yDpIMK1jX0Fc5esry4EwA=",
            "the salted hash does not match the stock server's stored value"
        );

        let mut state = state();
        state.password = "hu3ib5yDpIMK1jX0Fc5esry4EwA=".into();
        state.password_hashed = true;
        state.keypair = KEYPAIR.into();

        let mut req = request("probe");
        req.uid = "uid".into();
        req.server_password = Some(inner);
        admit(&mut state, &req, |_| false).expect("the plaintext password is accepted");
    }

    #[test]
    fn a_full_server_refuses() {
        let mut state = state();
        state.max_clients = 1;
        state.add_client("a".into(), "one".into(), String::new(), String::new());

        let mut req = request("two");
        req.uid = "b".into();
        assert_eq!(
            admit(&mut state, &req, |_| false),
            Err(Refused(error::SERVER_FULL))
        );
    }

    /// Reserved slots are extra seats, not free ones: a client without
    /// `b_client_use_reserved_slot` is still refused when the ordinary seats are
    /// full.
    #[test]
    fn reserved_slots_are_only_for_clients_that_may_use_them() {
        let mut state = state();
        state.max_clients = 1;
        state.settings.reserved_slots = 2;
        state.add_client("a".into(), "one".into(), String::new(), String::new());

        let mut guest = request("two");
        guest.uid = "b".into();
        assert_eq!(
            admit(&mut state, &guest, |_| false),
            Err(Refused(error::SERVER_FULL))
        );

        // A returning client whose group grants the permission gets the
        // reserved seat.
        let admin_group = crate::world::SERVER_ADMIN_GROUP;
        state.database.insert(
            "privileged".into(),
            crate::store::StoredClient {
                database_id: 99,
                uid: "privileged".into(),
                nickname: "privileged".into(),
                base_nickname: "privileged".into(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![admin_group],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        let mut privileged = request("privileged");
        privileged.uid = "privileged".into();
        admit(&mut state, &privileged, |_| false).expect("a reserved seat is used");
    }

    /// A new client joins the server's configured default group, not always the
    /// stock Guest group.
    #[test]
    fn a_new_client_joins_the_configured_default_group() {
        let mut state = state_with_admin();
        state.settings.default_server_group = 9;
        state.settings.default_channel_group = 7;

        let mut req = request("probe");
        req.uid = "uid".into();
        admit(&mut state, &req, |_| false).expect("admitted");
        let row = state.database.get("uid").expect("the row was created");
        assert_eq!(row.server_groups, vec![9]);
        assert_eq!(row.channel_group, 7);
    }

    /// A server that requires an identity level refuses a weak key, and says
    /// which level it wants.
    #[test]
    fn a_weak_identity_is_refused_with_the_needed_level() {
        let mut state = state();
        state.settings.needed_identity_security_level = 8;

        let mut weak = request("probe");
        weak.uid = "weak".into();
        weak.key_offset = 3;
        assert_eq!(
            admit(&mut state, &weak, |_| false),
            Err(Refused(error::IDENTITY_LEVEL))
        );

        // A strong enough key is admitted, and a level of 0 means no check.
        let mut strong = request("probe");
        strong.uid = "strong".into();
        strong.key_offset = 8;
        admit(&mut state, &strong, |_| false).expect("a strong key joins");
    }

    #[test]
    fn a_token_grants_its_group_once() {
        let mut state = state();
        state.tokens.push(crate::store::StoredToken {
            token: "abc".into(),
            description: String::new(),
            group: 9,
            channel_group: 0,
            channel: 0,
            token_type: 0,
            created_at: 0,
            uses_left: 1,
        });

        let mut req = request("probe");
        req.uid = "uid".into();
        req.token = Some("abc".into());
        let admitted = admit(&mut state, &req, |_| false).expect("admitted");
        assert!(admitted.server_groups.contains(&9), "{admitted:?}");
        assert_eq!(admitted.redeemed_token.as_deref(), Some("abc"));
        assert!(state.tokens.is_empty(), "a single-use key is removed");
    }

    #[test]
    fn an_unknown_token_is_refused() {
        let mut state = state();
        let mut req = request("probe");
        req.uid = "uid".into();
        req.token = Some("nope".into());
        assert_eq!(
            admit(&mut state, &req, |_| false),
            Err(Refused(error::INVALID_PRIVILEGE_KEY))
        );
    }

    #[test]
    fn a_reconnect_reuses_the_database_row() {
        let mut state = state();
        let mut req = request("probe");
        req.uid = "uid".into();
        let first = admit(&mut state, &req, |_| false).expect("first");
        let second = admit(&mut state, &req, |_| false).expect("second");
        assert_eq!(first.database_id, second.database_id);
        assert_eq!(state.database.get("uid").expect("row").total_connections, 2);
    }

    /// A row with no server group gets the default one.
    ///
    /// An official database can list a client only under a template group,
    /// which the import used to drop, leaving the row's `server_groups` empty.
    /// The client then joined with no permissions at all and was refused
    /// `channelsubscribe` because `i_client_max_channel_subscriptions` resolved
    /// to 0. The join must not leave such a client powerless.
    #[test]
    fn a_row_without_a_server_group_gets_the_default() {
        // An existing admin keeps this join from claiming Server Admin, so the
        // default group is the stock Guest one and the assertion is about the
        // fallback, not about the first-join promotion.
        let mut state = state_with_admin();
        state.database.insert(
            "uid".into(),
            crate::store::StoredClient {
                database_id: 7,
                uid: "uid".into(),
                nickname: "probe".into(),
                base_nickname: "probe".into(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: Vec::new(),
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );

        let mut req = request("probe");
        req.uid = "uid".into();
        let admitted = admit(&mut state, &req, |_| false).expect("the client joins");
        assert_eq!(
            admitted.server_groups,
            vec![state.settings.default_server_group],
            "a client with no group joined with no permissions"
        );
        // And the row is repaired, so the next save does not write the empty set
        // back.
        assert_eq!(
            state.database.get("uid").expect("row").server_groups,
            vec![state.settings.default_server_group]
        );
    }

    #[test]
    fn a_banned_client_is_refused() {
        let mut state = state();
        let mut req = request("probe");
        req.uid = "uid".into();
        assert_eq!(
            admit(&mut state, &req, |_| true),
            Err(Refused(error::BANNED))
        );
    }

    #[test]
    fn an_empty_nickname_is_refused() {
        let mut state = state();
        let mut req = request("   ");
        req.uid = "uid".into();
        assert_eq!(
            admit(&mut state, &req, |_| false),
            Err(Refused(error::PARAMETER_MISSING))
        );
    }

    #[test]
    fn a_protected_channel_needs_its_password() {
        let mut state = state();
        let mut req = request("probe");
        req.uid = "uid".into();

        state.with_protected_channel("Secret", "hunter2");

        // Asking for the channel by name with no password is refused, not
        // silently redirected: a redirect would look like the password worked.
        req.default_channel = Some("Secret".into());
        assert_eq!(
            admit(&mut state, &req, |_| false),
            Err(Refused(error::INVALID_CHANNEL_PASSWORD))
        );

        req.channel_password = Some("wrong".into());
        assert_eq!(
            admit(&mut state, &req, |_| false),
            Err(Refused(error::INVALID_CHANNEL_PASSWORD))
        );

        req.channel_password = Some("hunter2".into());
        let admitted = admit(&mut state, &req, |_| false).expect("the right password");
        let channel = state.channels[&admitted.channel].name.clone();
        assert_eq!(channel, "Secret");
    }

    #[test]
    fn a_temporary_password_opens_a_locked_server() {
        let mut state = state_with_admin();
        let inner = crate::store::password_hash("real");
        state.password = crate::store::salted_password_hash(&inner, &state.keypair);
        state.password_hashed = true;
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        state.temp_passwords.push(crate::world::TempPassword {
            password: "guest".into(),
            description: String::new(),
            channel: 0,
            start: now - 10,
            end: now + 60,
            creator: 0,
        });

        let mut req = request("probe");
        req.uid = "uid".into();

        // The client sends `base64(SHA-1(plaintext))`, never the plaintext.
        req.server_password = Some(crate::store::password_hash("guest"));
        admit(&mut state, &req, |_| false).expect("a live temporary password is accepted");

        req.server_password = Some(inner.clone());
        admit(&mut state, &req, |_| false).expect("the real password still works");

        req.server_password = Some(crate::store::password_hash("wrong"));
        assert_eq!(
            admit(&mut state, &req, |_| false),
            Err(Refused(error::INVALID_SERVER_PASSWORD))
        );

        // The same password, one second after its window closes.
        state.temp_passwords[0].end = now - 1;
        req.server_password = Some(crate::store::password_hash("guest"));
        assert_eq!(
            admit(&mut state, &req, |_| false),
            Err(Refused(error::INVALID_SERVER_PASSWORD))
        );
    }

    #[test]
    fn a_full_channel_is_refused() {
        let mut state = state();
        let mut req = request("probe");
        req.uid = "uid".into();

        state.with_protected_channel("Small", "");
        // The helper sets no password; give it a limit of one.
        let small_id = {
            let small = state
                .channels
                .values_mut()
                .find(|c| c.name == "Small")
                .expect("channel");
            small.max_clients = 1;
            small.id
        };

        // Someone is already there.
        let (id, _) =
            state.add_client("other".into(), "other".into(), String::new(), String::new());
        state.clients.get_mut(&id).expect("client").channel = small_id;

        req.default_channel = Some("Small".into());
        assert_eq!(
            admit(&mut state, &req, |_| false),
            Err(Refused(error::CHANNEL_FULL))
        );
    }

    /// A valid `authSign` for `shared_iv`, as the stock client builds it.
    ///
    /// The helper signs with a fixed scalar so the test exercises the real
    /// verification equation instead of trusting a fixture.
    fn signed_proof(shared_iv: &[u8], id: &str) -> (String, String, String) {
        use base64::prelude::{BASE64_STANDARD, Engine};
        use curve25519_dalek_ng::constants::ED25519_BASEPOINT_TABLE;
        use curve25519_dalek_ng::scalar::Scalar;
        use sha2::{Digest, Sha512};

        let scalar = Scalar::from_bytes_mod_order([7u8; 32]);
        let public = (&ED25519_BASEPOINT_TABLE * &scalar).compress().to_bytes();
        let message = crate::mytsid::message(shared_iv);
        let mut nonce = Sha512::new();
        nonce.update(scalar.to_bytes());
        nonce.update(&message);
        let r = Scalar::from_bytes_mod_order_wide(&nonce.finalize().into());
        let r_encoded = (&ED25519_BASEPOINT_TABLE * &r).compress().to_bytes();
        let mut k_hasher = Sha512::new();
        k_hasher.update(r_encoded);
        k_hasher.update(public);
        k_hasher.update(&message);
        let k = Scalar::from_bytes_mod_order_wide(&k_hasher.finalize().into());
        let s = r + k * scalar;

        let mut signature = [0u8; 64];
        signature[..32].copy_from_slice(&r_encoded);
        signature[32..].copy_from_slice(&s.to_bytes());
        (
            id.to_string(),
            BASE64_STANDARD.encode(public),
            BASE64_STANDARD.encode(signature),
        )
    }

    /// The account fields a TeamSpeak 6 client sends in `clientinit`.
    #[test]
    fn clientinit_parses_the_myteamspeak_account_fields() {
        let iv = [9u8; 64];
        let (id, key, signature) = signed_proof(&iv, "account-id=");
        let content = format!(
            "clientinit client_nickname=probe client_myteamspeak_id=unverified \
             client_myteamspeak_avatar=avatar client_integrations=twitch \
             client_active_integrations_info=subscription myTeamspeakId={id} \
             acTime=123 userPubKey={key} authSign={signature} pubSign pubSignCert"
        );
        let request = Request::parse(content.as_bytes());
        assert_eq!(
            request.client_myteamspeak_id.as_deref(),
            Some("unverified"),
            "the raw field is kept apart from the verified id"
        );
        assert_eq!(
            request.myteamspeak_id, None,
            "parse must not mark a raw client_myteamspeak_id as verified"
        );
        assert_eq!(request.my_teamspeak_id_raw.as_deref(), Some(id.as_str()));
        assert_eq!(request.myteamspeak_avatar.as_deref(), Some("avatar"));
        assert_eq!(request.integrations.as_deref(), Some("twitch"));
        assert_eq!(
            request.active_integrations_info.as_deref(),
            Some("subscription")
        );
        assert_eq!(
            request.verified_myteamspeak_id(&iv).as_deref(),
            Some(id.as_str()),
            "a valid per-connection proof must verify"
        );
        assert_eq!(
            request.verified_myteamspeak_id(&[8u8; 64]),
            None,
            "a proof is bound to the connection's shared IV"
        );
    }

    /// Verified account fields land on the live client; an unverified request
    /// leaves every field empty.
    #[test]
    fn verified_account_fields_are_stored_on_the_client() {
        let iv = [9u8; 64];
        let (id, key, signature) = signed_proof(&iv, "account-id=");
        let content = format!(
            "clientinit client_nickname=probe client_myteamspeak_avatar=avatar \
             client_integrations=twitch client_active_integrations_info=subscription \
             myTeamspeakId={id} userPubKey={key} authSign={signature}"
        );
        let mut request = Request::parse(content.as_bytes());
        request.myteamspeak_id = request.verified_myteamspeak_id(&iv);
        let mut world_state = state();
        let (live, _) =
            world_state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        request.store_myteamspeak_fields(world_state.clients.get_mut(&live).expect("client"));
        let client = &world_state.clients[&live];
        assert_eq!(client.myteamspeak_id, id);
        assert_eq!(client.myteamspeak_avatar, "avatar");
        assert_eq!(client.integrations, "twitch");
        assert_eq!(client.active_integrations_info, "subscription");

        // The same request with no verified ID must not copy the avatar or
        // integrations, even though `parse` read them off the wire.
        let mut unverified = request;
        unverified.myteamspeak_id = None;
        let mut world_state = state();
        let (live, _) =
            world_state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        unverified.store_myteamspeak_fields(world_state.clients.get_mut(&live).expect("client"));
        let client = &world_state.clients[&live];
        assert!(client.myteamspeak_id.is_empty());
        assert!(client.myteamspeak_avatar.is_empty());
        assert!(client.integrations.is_empty());
        assert!(client.active_integrations_info.is_empty());
    }

    /// A client that sends none of the account fields leaves them all absent.
    #[test]
    fn clientinit_without_account_fields_leaves_them_empty() {
        let request = Request::parse(b"clientinit client_nickname=probe");
        assert_eq!(request.myteamspeak_id, None);
        assert_eq!(request.client_myteamspeak_id, None);
        assert_eq!(request.myteamspeak_avatar, None);
        assert_eq!(request.integrations, None);
        assert_eq!(request.active_integrations_info, None);
        assert_eq!(request.my_teamspeak_id_raw, None);
        assert_eq!(request.user_pub_key, None);
        assert_eq!(request.auth_sign, None);
    }

    /// The stock `hwid` field is parsed, and an absent one is empty rather than
    /// treated as a match for every other client.
    #[test]
    fn clientinit_parses_the_hardware_id() {
        let request = Request::parse(b"clientinit client_nickname=probe hwid=machine-a");
        assert_eq!(request.hwid, "machine-a");
        let request = Request::parse(b"clientinit client_nickname=probe");
        assert_eq!(request.hwid, "");
    }

    /// An unverified or malformed proof never yields an account ID, even when
    /// the client also claims one through `client_myteamspeak_id`.
    #[test]
    fn an_unverified_myteamspeak_proof_is_not_relayed() {
        let iv = [9u8; 64];
        let (id, key, _) = signed_proof(&iv, "account-id=");
        let content = format!(
            "clientinit client_nickname=probe client_myteamspeak_id={id} \
             client_myteamspeak_avatar=avatar myTeamspeakId={id} \
             userPubKey={key} authSign=AAAA"
        );
        let request = Request::parse(content.as_bytes());
        assert_eq!(
            request.verified_myteamspeak_id(&iv),
            None,
            "a bad signature verified"
        );

        // The raw field alone is a claim, not a proof.
        let request =
            Request::parse(b"clientinit client_nickname=probe client_myteamspeak_id=account-id=");
        assert_eq!(request.verified_myteamspeak_id(&iv), None);
    }

    #[test]
    fn an_expired_ban_does_not_refuse() {
        let mut state = state_with_admin();
        let mut req = request("probe");
        req.uid = "uid".into();

        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        state.bans.push(crate::store::StoredBan {
            id: 1,
            ip: String::new(),
            uid: "uid".into(),
            nickname: "probe".into(),
            reason: "old".into(),
            created_at: now - 100,
            // One second in the past.
            expires_at: now - 1,
            creator: 0,
        });

        // The closure is the real check: an expired ban must not match.
        let is_banned = |state: &State| state.is_banned("uid", "", "probe");
        admit(&mut state, &req, is_banned).expect("an expired ban is not a ban");

        // A permanent one still does.
        state.bans[0].expires_at = 0;
        let is_banned = |state: &State| state.is_banned("uid", "", "probe");
        assert_eq!(
            admit(&mut state, &req, is_banned),
            Err(Refused(error::BANNED))
        );
    }
}

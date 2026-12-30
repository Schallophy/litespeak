//! The shared inner state a shell handle owns.
//!
//! The connection thread, the audio engine and the account side all talk to
//! one [`Inner`]: the snapshot, the event queue, the command channel and the
//! cached per-client details. It has no dependency on the runtime, which is
//! what lets this live below it.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

use crate::events::QueuedEvent;
use crate::state::Snapshot;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhisperGroup {
    pub kind: String,
    pub target: String,
    pub id: u64,
}

/// Who a text message goes to.
#[derive(Debug, Clone, Copy)]
pub enum TextTarget {
    Server,
    Channel,
    Client(i32),
}

/// Work the host thread asks the connection thread to perform.
#[derive(Debug)]
pub enum Command {
    /// Close the connection and stop the thread.
    Disconnect,
    SendText {
        target: TextTarget,
        message: String,
    },
    Poke {
        client_id: i32,
        message: String,
    },
    JoinChannel {
        channel_id: i64,
        password: Option<String>,
    },
    SetInputMuted(bool),
    SetOutputMuted(bool),
    SetAway {
        away: bool,
        message: Option<String>,
    },
    SetNickname(String),
    ListFiles {
        channel_id: i64,
        path: String,
        password: Option<String>,
    },
    Download {
        channel_id: i64,
        path: String,
        local: String,
        password: Option<String>,
        request_id: Option<i64>,
    },
    Upload {
        channel_id: i64,
        path: String,
        local: String,
        password: Option<String>,
        overwrite: bool,
        request_id: Option<i64>,
    },
    CancelTransfer(i64),
    /// Gate for the transmit path; capture keeps running either way.
    SetAudioEnabled(bool),
    /// Linear capture gain, applied before the silence gate and encoder.
    SetMicGain(f32),
    /// Linear playback volume for one remote client.
    SetUserVolume {
        client_id: i32,
        volume: f32,
    },
    /// Empty targets restore ordinary channel talk.
    SetWhisperTargets {
        clients: Vec<u16>,
        channels: Vec<u64>,
        groups: Vec<WhisperGroup>,
    },
    /// Kick a client off the server or out of its channel.
    KickClient {
        client_id: i32,
        /// 4 = channel kick, 5 = server kick, matching `Reason`.
        reason: u8,
        message: Option<String>,
    },
    /// Move a client to another channel.
    MoveClient {
        client_id: i32,
        channel_id: i64,
        password: Option<String>,
    },
    /// Ban by unique id, IP or nickname. At least one identifier is required.
    BanAdd {
        uid: Option<String>,
        ip: Option<String>,
        name: Option<String>,
        /// Ban duration in seconds; 0 means permanent.
        seconds: u64,
        reason: Option<String>,
    },
    /// Remove a ban by its id, or every ban when `ban_id` is 0.
    BanDelete {
        ban_id: i64,
    },
    /// Create a channel, optionally under `parent_id`.
    ChannelCreate {
        parent_id: Option<i64>,
        name: String,
        topic: Option<String>,
        description: Option<String>,
        password: Option<String>,
        max_clients: Option<i32>,
        order: Option<i64>,
        /// Official `channel_*` properties the typed fields do not cover.
        properties: BTreeMap<String, String>,
    },
    /// Rename a channel or change its topic, description or limits.
    ChannelEdit {
        channel_id: i64,
        name: Option<String>,
        topic: Option<String>,
        description: Option<String>,
        max_clients: Option<i32>,
        /// Official `channel_*` properties the typed fields do not cover.
        properties: BTreeMap<String, String>,
    },
    /// Delete a channel; `force` removes it even when clients are inside.
    ChannelDelete {
        channel_id: i64,
        force: bool,
    },
    /// Subscribe to or unsubscribe from a channel's events.
    ChannelSubscribe {
        channel_id: i64,
        subscribed: bool,
    },
    /// File the server-side complaint about a client.
    ComplainAdd {
        client_db_id: i64,
        message: String,
    },
    /// Drop a complaint, or every complaint when `client_db_id` is 0.
    ComplainDelete {
        client_db_id: i64,
        message: Option<String>,
    },
    /// Create a privilege key for a group. `group_id` is a server group id;
    /// `channel_id` is 0 for a server group token.
    PrivilegeKeyCreate {
        group_id: i64,
        channel_id: i64,
        description: Option<String>,
        /// `tokencustomset`, the documented `ident=… value=…|…` field.
        custom_set: Option<String>,
    },
    /// Redeem a privilege key.
    PrivilegeKeyUse {
        key: String,
    },
    /// List the privilege keys this client may see.
    PrivilegeKeyList,
    /// Give a client a channel group.
    SetClientChannelGroup {
        client_db_id: i64,
        channel_id: i64,
        group_id: i64,
    },
    /// Fetch the ban list, optionally paginated.
    ///
    /// The official server accepts `start` (skip entries) and `duration`
    /// (maximum entries returned); both are absent here when the caller wants
    /// the whole list.
    BanList {
        start: Option<u32>,
        duration: Option<u32>,
        /// `-count`: prefix the total number of bans to the first row.
        count: bool,
    },
    /// List the offline messages waiting for this client's uid.
    OfflineMessageList,
    /// Read one offline message by id.
    OfflineMessageGet {
        message_id: i64,
    },
    /// Delete one offline message, or every one when `message_id` is 0.
    OfflineMessageDelete {
        message_id: i64,
    },
    /// Send an offline message to a client uid.
    OfflineMessageSend {
        uid: String,
        subject: String,
        message: String,
    },
    /// Ask the server for its own variables (uptime, bandwidth, defaults).
    ServerVariables,
    /// Ask for one client's full variable set, which the book does not carry.
    ClientVariables {
        client_id: i32,
    },
    /// Create a temporary server password.
    TempPasswordAdd {
        password: String,
        description: String,
        /// Lifetime in seconds; 0 means the server default.
        seconds: u64,
        channel_id: i64,
        channel_password: String,
    },
    /// Delete a temporary password by its value.
    TempPasswordDelete {
        password: String,
    },
    /// List the temporary passwords this client may see.
    TempPasswordList,
    /// Ask for the permission list of one client.
    ClientPermissionList {
        client_db_id: i64,
        /// Ask for permission names as well as ids.
        permsid: bool,
    },
    /// Ask for the permission list of one channel.
    ChannelPermissionList {
        channel_id: i64,
        /// Ask for permission names as well as ids.
        permsid: bool,
    },
    /// Change another client's description, or grant/revoke its talk power.
    ClientEdit {
        client_id: i32,
        description: Option<String>,
        talk_power_granted: Option<bool>,
        /// Official `client_*` properties the typed fields do not cover.
        properties: BTreeMap<String, String>,
    },
    /// Update this client's own flags: channel commander, recording, phonetic
    /// name, hardware devices, avatar hash.
    ClientUpdate {
        channel_commander: Option<bool>,
        recording: Option<bool>,
        phonetic_name: Option<String>,
        input_hardware_enabled: Option<bool>,
        output_hardware_enabled: Option<bool>,
        avatar_hash: Option<String>,
        /// Official `client_*` properties the typed fields do not cover.
        properties: BTreeMap<String, String>,
    },
    /// Request talk power in the current channel.
    TalkPowerRequest {
        message: Option<String>,
    },
    /// Change the server's name, welcome message or client limit.
    ///
    /// `server_id` edits a virtual server other than the one this connection is
    /// on; without it the server the client is connected to is edited.
    ServerEdit {
        server_id: Option<i64>,
        name: Option<String>,
        welcome_message: Option<String>,
        max_clients: Option<i32>,
        /// Official `virtualserver_*` properties the typed fields do not cover.
        properties: BTreeMap<String, String>,
    },
    /// Delete a file or an empty directory in a channel.
    DeleteFile {
        channel_id: i64,
        path: String,
        password: Option<String>,
    },
    /// Rename a file in place, or move it to another channel.
    RenameFile {
        channel_id: i64,
        path: String,
        new_name: String,
        target_channel_id: Option<i64>,
        target_password: Option<String>,
        password: Option<String>,
    },
    /// Create a directory inside a channel's file area.
    CreateDirectory {
        channel_id: i64,
        path: String,
        password: Option<String>,
    },
    /// Create a server group.
    ///
    /// `group_type` is the protocol's `type`: `0` template, `1` regular,
    /// `2` query. `None` lets the server use its default, which is regular.
    ServerGroupCreate {
        name: String,
        group_type: Option<u8>,
    },
    /// Delete a server group; `force` removes it even while clients hold it.
    ServerGroupDelete {
        group_id: i64,
        force: bool,
    },
    /// Rename a server group.
    ServerGroupRename {
        group_id: i64,
        name: String,
    },
    /// Add a client to a server group.
    ServerGroupAddClient {
        group_id: i64,
        client_db_id: i64,
    },
    /// Remove a client from a server group.
    ServerGroupDelClient {
        group_id: i64,
        client_db_id: i64,
    },
    /// Create a channel group.
    ChannelGroupCreate {
        name: String,
        group_type: Option<u8>,
    },
    /// Delete a channel group.
    ChannelGroupDelete {
        group_id: i64,
        force: bool,
    },
    /// Rename a channel group.
    ChannelGroupRename {
        group_id: i64,
        name: String,
    },
    /// Grant a permission to one client in one channel.
    ChannelClientAddPerm {
        channel_id: i64,
        client_db_id: i64,
        /// Either the numeric id or the name; the protocol takes one or the other.
        permission_id: Option<i64>,
        permission_name: Option<String>,
        value: i32,
    },
    /// Revoke a permission from one client in one channel.
    ChannelClientDelPerm {
        channel_id: i64,
        client_db_id: i64,
        permission_id: Option<i64>,
        permission_name: Option<String>,
    },
    /// List the client database, newest first.
    ClientDbList {
        offset: Option<i64>,
        limit: Option<i64>,
        /// Ask for the total count instead of the entries.
        count: bool,
    },
    /// Find client database entries whose last nickname matches a pattern.
    ///
    /// With `uid` the pattern is matched against unique ids instead, which is
    /// how a caller resolves a uid to a database id.
    ClientDbFind {
        pattern: String,
        uid: bool,
    },
    /// Ask for one client database entry.
    ClientDbInfo {
        /// The official command accepts one or more `cldbid`s.
        client_db_ids: Vec<i64>,
    },
    /// Mark an offline message read or unread.
    OfflineMessageFlag {
        message_id: i64,
        read: bool,
    },
    /// Grant a permission to a server group.
    ServerGroupAddPerm {
        group_id: i64,
        permission_id: Option<i64>,
        permission_name: Option<String>,
        value: i32,
        negated: bool,
        skip: bool,
    },
    /// Revoke a permission from a server group.
    ServerGroupDelPerm {
        group_id: i64,
        permission_id: Option<i64>,
        permission_name: Option<String>,
    },
    /// Grant a permission to a channel group.
    ChannelGroupAddPerm {
        group_id: i64,
        permission_id: Option<i64>,
        permission_name: Option<String>,
        value: i32,
    },
    /// Revoke a permission from a channel group.
    ChannelGroupDelPerm {
        group_id: i64,
        permission_id: Option<i64>,
        permission_name: Option<String>,
    },
    /// Grant a permission to everyone in a channel.
    ChannelAddPerm {
        channel_id: i64,
        permission_id: Option<i64>,
        permission_name: Option<String>,
        value: i32,
    },
    /// Revoke a permission from everyone in a channel.
    ChannelDelPerm {
        channel_id: i64,
        permission_id: Option<i64>,
        permission_name: Option<String>,
    },
    /// Delete a client database entry.
    ClientDbDelete {
        client_db_id: i64,
    },
    /// Send a message to every server on this instance.
    GlobalMessage {
        message: String,
    },
    /// Invoke a plugin command.
    PluginInvoke {
        name: String,
        data: String,
        /// `channel`, `server` or `client`.
        target: String,
        client_id: Option<i32>,
    },
    /// Start writing the playback mix to a WAV file.
    ///
    /// Recording lives on the audio engine rather than on the connection: what
    /// is recorded is what the phone hears, which is produced by the playback
    /// tick and not by anything the server sends directly.
    RecordStart {
        path: String,
    },
    /// Stop the recording and patch its header.
    RecordStop,
    /// Create or change a server query login. Only a query client can do this.
    ClientSetServerQueryLogin {
        login_name: String,
        password: Option<String>,
        /// The database id to set it for; `None` means this client.
        client_db_id: Option<i64>,
    },
    /// Place one client in the 3D field, or clear it with `None`.
    ///
    /// This is a local audio setting, not a protocol message: the server has no
    /// concept of where a listener is. Setting it changes the mix only.
    SetUserPosition {
        client_id: i32,
        /// `None` clears the position and mixes the client centred again.
        position: Option<(f32, f32)>,
    },
    /// Clear every position, turning 3D sound off.
    ClearPositions,
    /// Write one line to the server log.
    ///
    /// The level is a string (`error`, `warning`, `debug`, `info`) mapped to the
    /// protocol enum in one place, the same way the group type and the plugin
    /// target are.
    LogAdd {
        level: String,
        message: String,
    },
    /// Read the custom entries stored on one client.
    ///
    /// The reply is nameless on the wire, so it is declared by type and matched
    /// back on `return_code` — see `Connection::send_expecting`.
    CustomInfo {
        client_db_id: i64,
    },
    /// Find clients by one of their custom entries.
    CustomSearch {
        ident: String,
        pattern: String,
    },
    /// Find connected clients whose nickname matches a pattern.
    ClientFind {
        pattern: String,
    },
    /// Ask for one permission's value on the server.
    ///
    /// The official command accepts either `permid` or `permsid`; exactly one
    /// is expected here, mirroring the server.
    PermGet {
        permission_id: Option<i64>,
        permission_name: Option<String>,
    },
    /// Ask for this server's full record: the settings `serverinfo` reports.
    ServerInfo,
    /// Serialise the whole server into a text snapshot.
    ///
    /// There is no matching deploy command: `serversnapshotdeploy` is a
    /// ServerQuery operation and a client connection is refused with
    /// `invalid client type`. Restoring a snapshot needs the query transport,
    /// which this crate does not speak.
    ServerSnapshotCreate,
    /// Create a virtual server on this instance.
    ServerCreate {
        name: String,
    },
    /// Delete a virtual server.
    ServerDelete {
        server_id: i64,
    },
    /// Start a stopped virtual server.
    ServerStart {
        server_id: i64,
    },
    /// Stop a running virtual server without removing it.
    ServerStop {
        server_id: i64,
        reason: Option<String>,
    },
    /// Stop the whole server instance.
    ServerProcessStop {
        reason: Option<String>,
    },
    /// Change server-instance settings.
    ///
    /// Every field is optional because `instanceedit` only sends what the caller
    /// sets; an unset field keeps its current value. The properties are the
    /// `serverinstance_*` ones `instanceinfo` reports.
    InstanceEdit {
        filetransfer_port: Option<i32>,
        max_download_bandwidth: Option<i64>,
        max_upload_bandwidth: Option<i64>,
        guest_serverquery_group: Option<i64>,
        serverquery_flood_commands: Option<i64>,
        serverquery_flood_time: Option<i64>,
        serverquery_ban_time: Option<i64>,
        template_serveradmin_group: Option<i64>,
        template_serverdefault_group: Option<i64>,
        template_channeladmin_group: Option<i64>,
        template_channeldefault_group: Option<i64>,
        pending_connections_per_ip: Option<i64>,
        /// Official `serverinstance_*` properties the typed fields do not cover.
        properties: BTreeMap<String, String>,
    },
    /// Subscribe to every channel, so the tree shows members everywhere.
    ///
    /// The connection subscribes automatically once the first server event
    /// arrives; these two exist for a shell that wants to change it afterwards,
    /// e.g. to stop the traffic on a metered link.
    ChannelSubscribeAll,
    /// Stop receiving events for channels other than the current one.
    ChannelUnsubscribeAll,
    /// Edit a client's database entry: description, icon, phonetic name.
    ///
    /// Distinct from [`Command::ClientDbDelete`], which removes the record.
    /// `clientdbedit` only sends the properties the caller sets, so an empty
    /// edit is refused locally rather than sent as a no-op.
    ClientDbEdit {
        client_db_id: i64,
        description: Option<String>,
        icon_id: Option<i64>,
        phonetic_name: Option<String>,
        /// Official `client_*` database properties the typed fields do not cover.
        properties: BTreeMap<String, String>,
    },
    /// Ban one connected client. Their connection id is what the server takes,
    /// so this is the ban you can issue without knowing their uid.
    BanClient {
        client_id: i32,
        /// Ban duration; `None` means permanent.
        seconds: Option<i64>,
        reason: Option<String>,
    },
    /// Ask for one channel's description.
    ///
    /// The description is not part of the channel tree the bookkeeping keeps,
    /// so it is fetched on demand; the answer arrives as `channel_edited`.
    ChannelDescription {
        channel_id: i64,
    },
    /// Ask for the full channel list.
    ///
    /// The flags are the protocol's `-topic`, `-flags`, `-voice`, `-limits`,
    /// `-icon` and `-secondsempty`: each asks the server to include more fields.
    ChannelList {
        topic: bool,
        flags: bool,
        voice: bool,
        limits: bool,
        icon: bool,
        seconds_empty: bool,
    },
    /// Resolve a client database id from a unique id.
    ClientDbIdFromUid {
        uid: String,
    },
    /// Ask which permission a client has in a channel, and at what value.
    PermOverview {
        channel_id: i64,
        client_db_id: i64,
        permission_id: Option<i64>,
        permission_name: Option<String>,
    },
    /// Ask for one connected client's full record.
    ClientInfo {
        /// The official command accepts one or more `clid`s.
        client_ids: Vec<i32>,
    },
    /// Ask for one channel's full record, including its description.
    ChannelInfo {
        channel_id: i64,
    },
    /// Find channels whose name matches a pattern.
    ChannelFind {
        pattern: String,
    },
    /// List every client on the server, whether or not this client sees them.
    ///
    /// The flags are the protocol's `-uid`, `-away`, `-voice`, `-times`,
    /// `-groups`, `-info`, `-country` and `-ip`: each asks the server to include
    /// more fields in the reply. They are command options, not `name=value`
    /// arguments, so they are appended as bare tokens.
    ClientList {
        uid: bool,
        away: bool,
        voice: bool,
        times: bool,
        groups: bool,
        info: bool,
        country: bool,
        ip: bool,
        /// `-badges`: report each client's badges (myTeamSpeak and integrations).
        badges: bool,
    },
    /// List every virtual server on this instance.
    ///
    /// `all` lists every server in the database rather than only those on this
    /// instance; `short` trims the reply; `onlyoffline` filters to stopped ones.
    ServerList {
        uid: bool,
        all: bool,
        short: bool,
        only_offline: bool,
    },
    /// Ask who this connection is: ids, uid and the server it landed on.
    WhoAmI,
    /// Ask the server for its version banner.
    Version,
    /// Ask for the host's machine information.
    HostInfo,
    /// Ask for instance-wide settings: ports, quotas, template groups.
    InstanceInfo,
    /// List the server's listening addresses.
    BindingList {
        subsystem: Option<String>,
    },
    /// Resolve a permission's numeric id from its name.
    PermIdByName {
        permission_name: String,
    },
    /// Rebuild a server's permission set from its templates.
    PermReset,
    /// Resolve a virtual server's id from its port.
    ServerIdByPort {
        port: i32,
    },
    /// Move a channel under a new parent, or reorder it within the current one.
    ///
    /// Distinct from [`Command::ChannelEdit`], which cannot change a parent:
    /// the protocol puts the tree move in its own message.
    ChannelMove {
        channel_id: i64,
        parent_id: i64,
        /// The channel to sort after; `None` means "last".
        order: Option<i64>,
    },
    /// Copy a server group into a new one, or onto an existing one.
    ///
    /// `target_group_id` of 0 creates a new group; a real id overwrites that
    /// group's permissions instead, which is how the desktop client restores a
    /// group from a template.
    ServerGroupCopy {
        source_group_id: i64,
        target_group_id: i64,
        name: String,
        /// `true` copies the query template rather than the regular one.
        query: bool,
    },
    /// Copy a channel group, with the same create-or-overwrite rule as
    /// [`Command::ServerGroupCopy`].
    ChannelGroupCopy {
        source_group_id: i64,
        target_group_id: i64,
        name: String,
        query: bool,
    },
    /// Grant a permission to every group of one type, so future groups inherit
    /// it. `query` selects the template the permission is added to.
    ServerGroupAutoAddPerm {
        query: bool,
        permission_id: Option<i64>,
        permission_name: Option<String>,
        value: i32,
        negated: bool,
        skip: bool,
    },
    /// Remove an inherited permission from one group template.
    ServerGroupAutoDelPerm {
        query: bool,
        permission_id: Option<i64>,
        permission_name: Option<String>,
    },
    /// Grant a global permission to one client, independent of any group.
    ClientAddPerm {
        client_db_id: i64,
        permission_id: Option<i64>,
        permission_name: Option<String>,
        value: i32,
        skip: bool,
    },
    /// Revoke a global permission from one client.
    ClientDelPerm {
        client_db_id: i64,
        permission_id: Option<i64>,
        permission_name: Option<String>,
    },
    /// Store one custom key/value pair on a client's database entry.
    CustomSet {
        client_db_id: i64,
        ident: String,
        value: String,
    },
    /// Delete one custom entry from a client.
    CustomDelete {
        client_db_id: i64,
        ident: String,
    },
    /// Redeem a privilege key through the token API.
    ///
    /// Distinct from [`Command::PrivilegeKeyUse`], which redeems through the
    /// older `privilegekeyuse`. Both exist because a key's origin decides which
    /// one the server accepts.
    TokenUse {
        token: String,
    },
    /// Delete a privilege key created through the older `privilegekeyadd`.
    PrivilegeKeyDelete {
        key: String,
    },
    /// List the clients in a server group.
    ServerGroupClientList {
        group_id: i64,
        /// Ask the server to include each member's nickname and uid.
        names: bool,
    },
    /// List the permissions a server group carries.
    ServerGroupPermList {
        group_id: i64,
        /// Ask for permission names as well as ids.
        permsid: bool,
    },
    /// List channel-group memberships. All three filters are optional: the
    /// server returns every assignment when none is given, or narrows by
    /// channel, by client, or by group.
    ChannelGroupClientList {
        channel_id: Option<i64>,
        client_db_id: Option<i64>,
        group_id: Option<i64>,
    },
    /// List the permissions a channel group carries.
    ChannelGroupPermList {
        group_id: i64,
        /// Ask for permission names as well as ids.
        permsid: bool,
    },
    /// List the permissions one client holds in one channel.
    ChannelClientPermList {
        channel_id: i64,
        client_db_id: i64,
        /// Ask for permission names as well as ids.
        permsid: bool,
    },
    /// List the server groups one client belongs to.
    ServerGroupsByClient {
        client_db_id: i64,
    },
    /// Resolve client ids from unique ids.
    ClientIds {
        uid: String,
    },
    /// Resolve a client's nickname from its database id.
    ClientNameFromDbId {
        client_db_id: i64,
    },
    /// Resolve a client's nickname from its unique id.
    ClientNameFromUid {
        uid: String,
    },
    /// Resolve a client's unique id from its connection id.
    ClientUidFromClid {
        client_id: i32,
    },
    /// Ask for one client's connection statistics: ping, packet loss, traffic.
    ClientConnectionInfo {
        client_id: i32,
    },
    /// Ask for the server's own connection statistics.
    ServerConnectionInfo,
    /// Ask for one file's metadata without listing its directory.
    FileInfo {
        channel_id: i64,
        /// The official command accepts one or more file paths.
        paths: Vec<String>,
        password: Option<String>,
    },
    /// Ask which groups and clients carry one permission.
    PermFind {
        permission_id: Option<i64>,
        permission_name: Option<String>,
    },
    /// Ask for the whole permission catalogue: id, name and description.
    PermList,
    /// Read the server log.
    LogView {
        lines: Option<i64>,
        reverse: Option<bool>,
        instance_log: Option<bool>,
        offset: Option<i64>,
    },
    /// Create a privilege key through the newer token API.
    ///
    /// Distinct from [`Command::PrivilegeKeyCreate`], which uses the older
    /// `privilegekeyadd`: the token API can also carry a custom set, and its
    /// keys show up in [`Command::TokenList`].
    TokenAdd {
        group_id: i64,
        channel_id: i64,
        description: Option<String>,
        /// `tokencustomset`, the documented `ident=… value=…|…` field.
        custom_set: Option<String>,
    },
    /// List the privilege keys created through the token API.
    TokenList,
    /// Delete one privilege key, whichever API created it.
    TokenDelete {
        token: String,
    },
    /// List complaints, optionally only those against one client.
    ComplainList {
        client_db_id: Option<i64>,
    },
    /// Close a client's chat tab, locally on their side.
    ClientChatClose {
        client_id: i32,
    },
    /// Ask for the transfers currently running on the server.
    FiletransferList,
    /// Abort one transfer, and optionally delete its partial file.
    StopFiletransfer {
        server_id: i64,
        delete: bool,
    },
    /// Download one server icon (`/icon_<id>`) into the cache.
    ///
    /// Icons are ordinary files in the root channel; the desktop client fetches
    /// them the same way. Ids already cached or already failed are ignored, so a
    /// shell can ask for every group and channel it renders without tracking
    /// which ones are done.
    FetchIcon {
        icon_id: i64,
    },
}

/// How many events may wait for a shell before the oldest droppable one goes.
///
/// A shell that stops draining — minimised window, blocked UI thread, a screen
/// that has no handler for the event — used to grow this queue without bound,
/// while the audio queues right below it had a cap for exactly that reason.
///
/// The cap is not "drop the oldest": events are not interchangeable. Losing
/// `user_joined` leaves the member list wrong until the next full snapshot,
/// while losing `text_message` loses something that exists nowhere else. So the
/// queue keeps the newest `MAX_QUEUED_EVENTS` and, when it has to make room,
/// prefers to discard the oldest event whose content the snapshot can
/// reconstruct (see [`is_recoverable_from_snapshot`]).
pub const MAX_QUEUED_EVENTS: usize = 512;

/// Whether an event only reports a difference the snapshot already holds.
///
/// The member and channel lists live in [`Snapshot`], so an event describing a
/// change to them can be reconstructed by re-reading it. Messages, pokes, file
/// transfers, errors and account results cannot: they carry content that was
/// never in the snapshot, and dropping one is a permanent loss.
pub fn is_recoverable_from_snapshot(kind: &str) -> bool {
    matches!(
        kind,
        "connected"
            | "disconnected"
            | "reconnecting"
            | "user_joined"
            | "user_left"
            | "user_moved"
            | "user_renamed"
            | "user_mute_changed"
            | "user_away_changed"
            | "channel_created"
            | "channel_renamed"
            | "channel_removed"
    )
}

pub struct Inner {
    connected: AtomicBool,
    /// myTeamSpeak badges per client, as `clientlist -badges` reports them.
    ///
    /// `client_signed_badges` only arrives for the client itself, in its own
    /// `cliententerview`; the list request is the one place the server names
    /// every client's badges, and the bookkeeping layer never sees it.
    client_badges: Mutex<HashMap<i32, Vec<String>>>,
    /// Version, platform and connection timestamps per client, from
    /// `clientlist -info -times`.
    ///
    /// The bookkeeping layer never folds that reply into the book, so this is
    /// the only place those fields exist. They are merged into the snapshot the
    /// same way `client_badges` is.
    client_details: Mutex<HashMap<i32, crate::state::ClientDetails>>,
    /// The command name behind each outstanding return code.
    ///
    /// The server answers a list with `error 1281` instead of an empty answer;
    /// the name is what turns that error back into the list's `*_done` event.
    /// Entries are removed when the result arrives, so the map only holds
    /// commands that are actually in flight.
    command_names: Mutex<HashMap<u16, String>>,
    /// When each outstanding command was sent, by `return_code`.
    ///
    /// A command the server never answers produces neither `command_ok` nor
    /// `command_error`, so without a deadline the caller waits forever and the
    /// only clue is a spinner. The entry is removed when the result arrives;
    /// what is left over after the timeout is reported as a `command_error`.
    command_deadlines: Mutex<HashMap<u16, std::time::Instant>>,
    /// Set once `clientdisconnect` has been handed to the connection. `close`
    /// waits on this instead of sleeping a fixed time: the socket must be
    /// dropped only after the packet is on the wire, and the wait has to end
    /// the moment it is.
    goodbye_sent: AtomicBool,
    pub events: Mutex<VecDeque<QueuedEvent>>,
    state: Mutex<Snapshot>,
    /// The identity in use, as the TS3 `counterVkey` string, once the connection
    /// thread has built or parsed one. Every shell reads this to persist it, and
    /// without it the server sees a new UID on every launch.
    identity: Mutex<Option<String>>,
    /// Snapshot JSON cached by revision, so a 20 ms poll that changes nothing
    /// does not re-serialize the member list.
    cached_json: Mutex<(u64, String)>,
    pub commands: mpsc::UnboundedSender<Command>,
    /// Captured PCM16 waiting for the encoder (written by the host thread).
    capture: Mutex<VecDeque<i16>>,
    volume_gate_db: AtomicI32,
    skip_music_gate: AtomicBool,
    /// Decoded PCM16 waiting for playback (written by the connection thread).
    playback: Mutex<VecDeque<i16>>,
    /// Client ids currently transmitting, for the speaking indicator.
    talking: Mutex<Vec<i32>>,
    /// The myTeamSpeak account side, once a shell has built it. Present on every
    /// session: the account is independent of the connection, so it can be
    /// logged into before the first server is joined and it survives a
    /// disconnect.
    account: Mutex<Option<Arc<crate::account::AccountEngine>>>,
    /// Group, channel and server icons fetched from this server.
    ///
    /// Kept off the snapshot on purpose: the snapshot is serialized on every
    /// frame, and a map of absolute paths does not belong in something a UI
    /// reads 60 times a second. The snapshot carries the same data as
    /// [`crate::state::Snapshot::icons`], refreshed when this changes.
    icons: Mutex<crate::icons::IconCache>,
}

/// 20 ms at 48 kHz mono — one Opus frame, and one AudioTrack buffer.
pub const FRAME_SAMPLES: usize = 960;

pub const DEFAULT_VOLUME_GATE_DB: i32 = -45;
pub const MIN_VOLUME_GATE_DB: i32 = -80;
pub const MAX_VOLUME_GATE_DB: i32 = 0;
const VOLUME_GATE_OFF: i32 = i32::MIN;

/// Half a second of audio. Beyond that the UI is not draining, and buffering
/// more would only add latency when it starts again.
pub const MAX_QUEUED_SAMPLES: usize = FRAME_SAMPLES * 25;

impl Inner {
    /// A fresh, disconnected inner state with a command channel whose receiver
    /// the caller owns.
    ///
    /// Both session constructors build exactly this, and a test needs it too;
    /// the field list is long enough that a second copy is how the two drift.
    pub fn new(commands: mpsc::UnboundedSender<Command>) -> Inner {
        Inner {
            connected: AtomicBool::new(false),
            goodbye_sent: AtomicBool::new(false),
            command_names: Mutex::new(HashMap::new()),
            command_deadlines: Mutex::new(HashMap::new()),
            client_badges: Mutex::new(HashMap::new()),
            client_details: Mutex::new(HashMap::new()),
            events: Mutex::new(VecDeque::new()),
            state: Mutex::new(Snapshot::default()),
            cached_json: Mutex::new((u64::MAX, String::new())),
            commands,
            capture: Mutex::new(VecDeque::new()),
            volume_gate_db: AtomicI32::new(DEFAULT_VOLUME_GATE_DB),
            skip_music_gate: AtomicBool::new(true),
            playback: Mutex::new(VecDeque::new()),
            talking: Mutex::new(Vec::new()),
            identity: Mutex::new(None),
            account: Mutex::new(None),
            icons: Mutex::new(crate::icons::IconCache::default()),
        }
    }

    /// Runs `f` against the icon cache under the lock.
    pub fn with_session_icons<R>(&self, f: impl FnOnce(&mut crate::icons::IconCache) -> R) -> R {
        match self.icons.lock() {
            Ok(mut cache) => f(&mut cache),
            Err(poisoned) => f(&mut poisoned.into_inner()),
        }
    }

    /// Points the icon cache at `dir` and preloads what a previous run wrote.
    pub fn set_icon_dir(&self, dir: std::path::PathBuf) {
        let loaded = crate::icons::IconCache::load(&dir);
        self.with_session_icons(|cache| *cache = loaded);
        let entries: Vec<crate::icons::CachedIcon> =
            self.with_session_icons(|cache| cache.entries().values().cloned().collect());
        self.with_state(|snapshot| snapshot.set_icons(entries));
    }

    pub fn set_connected(&self, value: bool) {
        self.connected.store(value, Ordering::Release);
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    pub fn set_client_badges(&self, client_id: i32, badges: Vec<String>) {
        match self.client_badges.lock() {
            Ok(mut map) => {
                map.insert(client_id, badges);
            }
            Err(poisoned) => {
                poisoned.into_inner().insert(client_id, badges);
            }
        }
    }

    pub fn set_client_details(&self, client_id: i32, details: crate::state::ClientDetails) {
        match self.client_details.lock() {
            Ok(mut map) => {
                map.insert(client_id, details);
            }
            Err(poisoned) => {
                poisoned.into_inner().insert(client_id, details);
            }
        }
    }

    /// Updates only the fields a later reply actually carried.
    ///
    /// `clientlist` supplies version/platform/times, `clientinfo` supplies the
    /// avatar UID and myTeamSpeak fields; replacing the whole entry would make
    /// whichever reply arrived second blank the other one's fields.
    pub fn update_client_details(
        &self,
        client_id: i32,
        update: impl FnOnce(&mut crate::state::ClientDetails),
    ) {
        match self.client_details.lock() {
            Ok(mut map) => update(map.entry(client_id).or_default()),
            Err(poisoned) => update(poisoned.into_inner().entry(client_id).or_default()),
        }
    }

    /// Drops the side tables for clients that are no longer on the server.
    ///
    /// Both maps are keyed by the connection id, and the server hands those out
    /// again after a reconnect. Without this a new client inherits the version,
    /// platform and badges of whoever held the id last, which shows up as a
    /// member list that reports someone else's version for the first few
    /// hundred milliseconds after reconnecting. The maps also grew without
    /// bound for the life of the session.
    pub fn retain_clients(&self, live: &std::collections::HashSet<i32>) {
        match self.client_details.lock() {
            Ok(mut map) => map.retain(|id, _| live.contains(id)),
            Err(poisoned) => poisoned.into_inner().retain(|id, _| live.contains(id)),
        }
        match self.client_badges.lock() {
            Ok(mut map) => map.retain(|id, _| live.contains(id)),
            Err(poisoned) => poisoned.into_inner().retain(|id, _| live.contains(id)),
        }
    }

    pub fn client_details(&self) -> HashMap<i32, crate::state::ClientDetails> {
        match self.client_details.lock() {
            Ok(map) => map.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    pub fn client_badges(&self) -> HashMap<i32, Vec<String>> {
        match self.client_badges.lock() {
            Ok(map) => map.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    pub fn record_command_name(&self, command_id: u16, name: &str) {
        match self.command_names.lock() {
            Ok(mut map) => {
                map.insert(command_id, name.to_string());
            }
            Err(poisoned) => {
                poisoned.into_inner().insert(command_id, name.to_string());
            }
        }
        match self.command_deadlines.lock() {
            Ok(mut map) => {
                map.insert(command_id, std::time::Instant::now());
            }
            Err(poisoned) => {
                poisoned
                    .into_inner()
                    .insert(command_id, std::time::Instant::now());
            }
        }
    }

    pub fn take_command_name(&self, command_id: u16) -> Option<String> {
        match self.command_deadlines.lock() {
            Ok(mut map) => {
                map.remove(&command_id);
            }
            Err(poisoned) => {
                poisoned.into_inner().remove(&command_id);
            }
        }
        match self.command_names.lock() {
            Ok(mut map) => map.remove(&command_id),
            Err(poisoned) => poisoned.into_inner().remove(&command_id),
        }
    }

    /// Commands whose answer has not arrived within `timeout`, with their names.
    ///
    /// Removes them as it reports them, so each command is reported once. A
    /// command still in flight after the timeout is not retried: the reply may
    /// still arrive and the server may still act on it, and the caller needs to
    /// know that rather than see the command vanish.
    pub fn take_expired_commands(&self, timeout: std::time::Duration) -> Vec<(u16, String)> {
        let now = std::time::Instant::now();
        let expired: Vec<u16> = match self.command_deadlines.lock() {
            Ok(mut map) => {
                let expired = map
                    .iter()
                    .filter(|(_, sent)| now.duration_since(**sent) >= timeout)
                    .map(|(id, _)| *id)
                    .collect::<Vec<_>>();
                for id in &expired {
                    map.remove(id);
                }
                expired
            }
            Err(poisoned) => {
                let mut map = poisoned.into_inner();
                let expired = map
                    .iter()
                    .filter(|(_, sent)| now.duration_since(**sent) >= timeout)
                    .map(|(id, _)| *id)
                    .collect::<Vec<_>>();
                for id in &expired {
                    map.remove(id);
                }
                expired
            }
        };
        expired
            .into_iter()
            .map(|id| {
                let name = match self.command_names.lock() {
                    Ok(mut map) => map.remove(&id),
                    Err(poisoned) => poisoned.into_inner().remove(&id),
                };
                (id, name.unwrap_or_default())
            })
            .collect()
    }

    pub fn mark_goodbye_sent(&self) {
        self.goodbye_sent.store(true, Ordering::Release);
    }

    pub fn clear_goodbye_sent(&self) {
        self.goodbye_sent.store(false, Ordering::Release);
    }

    pub fn goodbye_sent(&self) -> bool {
        self.goodbye_sent.load(Ordering::Acquire)
    }

    pub fn push_event(&self, event: QueuedEvent) {
        let mut queue = match self.events.lock() {
            Ok(queue) => queue,
            Err(poisoned) => poisoned.into_inner(),
        };
        if queue.len() < MAX_QUEUED_EVENTS {
            queue.push_back(event);
            return;
        }

        // Full. Make room by discarding the oldest event the snapshot can
        // reconstruct; if the queue is entirely irreplaceable content, drop the
        // oldest anyway rather than grow without bound — a shell that has
        // stopped draining for this long is not going to read any of it.
        if let Some(index) = queue
            .iter()
            .position(|queued| is_recoverable_from_snapshot(&queued.kind))
        {
            queue.remove(index);
            if index == 0 {
                log::debug!("event queue full: dropped a state event the snapshot still holds");
            }
        } else {
            log::warn!(
                "event queue full of {} unrecoverable events: dropping the oldest",
                queue.len()
            );
            queue.pop_front();
        }
        queue.push_back(event);
    }

    /// Runs `f` against the snapshot under the lock. All snapshot access goes
    /// through here, so the lock discipline lives in one place.
    pub fn with_state<R>(&self, f: impl FnOnce(&mut Snapshot) -> R) -> R {
        match self.state.lock() {
            Ok(mut snapshot) => f(&mut snapshot),
            Err(poisoned) => f(&mut poisoned.into_inner()),
        }
    }

    pub fn talking(&self) -> Vec<i32> {
        match self.talking.lock() {
            Ok(ids) => ids.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Installs the account engine. Called once, while the handle is being built.
    pub fn set_account_engine(&self, engine: Arc<crate::account::AccountEngine>) {
        *self.account.lock().unwrap_or_else(|e| e.into_inner()) = Some(engine);
    }

    /// The account engine, if one was built.
    pub fn account_engine(&self) -> Option<Arc<crate::account::AccountEngine>> {
        self.account
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The six myTeamSpeak parameters for this connection, if the account can
    /// sign. Called from the connection thread, which owns the IV.
    pub fn myts_params(&self, shared_iv: &[u8]) -> Option<crate::account::mytsid::MytsParams> {
        self.account_engine()?.myts_params(shared_iv)
    }

    /// The account report as last published, for a quick read.
    pub fn account_snapshot(&self) -> Option<crate::account::AccountReport> {
        self.account_engine()?;
        Some(self.with_state(|snapshot| snapshot.account.clone()))
    }

    /// Records the identity the connection thread ended up using, so a shell can
    /// persist it. Called once per session, right after the identity is built.
    pub fn set_identity(&self, value: String) {
        let mut slot = self.identity.lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(value);
    }

    /// The identity in `counterVkey` form, or `None` before the session started.
    pub fn identity(&self) -> Option<String> {
        self.identity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns true when the speaking set changed, so the caller can bump the
    /// revision and let the UI repaint exactly once.
    pub fn set_talking(&self, ids: Vec<i32>) -> bool {
        let changed = {
            let mut current = match self.talking.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if *current == ids {
                false
            } else {
                *current = ids;
                true
            }
        };
        if changed {
            let ids = self.talking();
            self.with_state(|snapshot| {
                snapshot.set_talking(&ids);
            });
        }
        changed
    }

    // ── audio ───────────────────────────────────────────────────────────────

    pub fn set_volume_gate(&self, threshold: Option<i32>) {
        let value = threshold
            .map(|db| db.clamp(MIN_VOLUME_GATE_DB, MAX_VOLUME_GATE_DB))
            .unwrap_or(VOLUME_GATE_OFF);
        self.volume_gate_db.store(value, Ordering::Relaxed);
    }

    pub fn volume_gate(&self) -> Option<i32> {
        let value = self.volume_gate_db.load(Ordering::Relaxed);
        (value != VOLUME_GATE_OFF).then_some(value)
    }

    pub fn set_skip_music_gate(&self, skip: bool) {
        self.skip_music_gate.store(skip, Ordering::Relaxed);
    }

    pub fn skip_music_gate(&self) -> bool {
        self.skip_music_gate.load(Ordering::Relaxed)
    }

    pub fn push_capture(&self, samples: &[i16]) {
        let mut queue = self.capture.lock().unwrap_or_else(|e| e.into_inner());
        // A single call can be larger than the whole budget — a shell that hands
        // over a second of audio at once would otherwise push past the limit and
        // stay there. Only the newest `MAX_QUEUED_SAMPLES` survive, because
        // sending late audio is worse than a gap.
        let samples = if samples.len() > MAX_QUEUED_SAMPLES {
            &samples[samples.len() - MAX_QUEUED_SAMPLES..]
        } else {
            samples
        };
        if queue.len() + samples.len() > MAX_QUEUED_SAMPLES {
            let drop = (queue.len() + samples.len()).saturating_sub(MAX_QUEUED_SAMPLES);
            let drop = drop.min(queue.len());
            queue.drain(..drop);
        }
        queue.extend(samples.iter().copied());
    }

    /// Takes at most one frame; `None` when there is not enough captured audio.
    pub fn take_capture_frame(&self) -> Option<Vec<i16>> {
        let mut queue = self.capture.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() < FRAME_SAMPLES {
            return None;
        }
        Some(queue.drain(..FRAME_SAMPLES).collect())
    }

    /// Drops captured audio that piled up while the mic was muted.
    pub fn clear_capture(&self) {
        self.capture
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn push_playback(&self, samples: &[i16]) {
        let mut queue = self.playback.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() + samples.len() > MAX_QUEUED_SAMPLES {
            let drop = (queue.len() + samples.len()).saturating_sub(MAX_QUEUED_SAMPLES);
            let drop = drop.min(queue.len());
            queue.drain(..drop);
        }
        queue.extend(samples.iter().copied());
    }

    /// Fills `out` and returns how many samples were written. Never blocks.
    pub fn read_playback(&self, out: &mut [i16]) -> usize {
        let mut queue = self.playback.lock().unwrap_or_else(|e| e.into_inner());
        let count = out.len().min(queue.len());
        for slot in out.iter_mut().take(count) {
            *slot = queue.pop_front().unwrap_or(0);
        }
        count
    }

    pub fn clear_audio(&self) {
        self.clear_capture();
        self.playback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// The snapshot's revision, without cloning it.
    ///
    /// A shell that draws the snapshot every frame needs to know *whether*
    /// anything changed far more often than it needs the snapshot itself.
    /// Reading the revision takes the state lock for one integer; cloning
    /// takes it for every string, channel and client in the world.
    pub fn revision(&self) -> u64 {
        self.with_state(|snapshot| snapshot.rev)
    }

    pub fn snapshot_json(&self) -> String {
        let revision = self.revision();
        if let Ok(cache) = self.cached_json.lock() {
            if cache.0 == revision {
                return cache.1.clone();
            }
        }
        let json = self.with_state(|snapshot| {
            serde_json::to_string(snapshot).unwrap_or_else(|e| {
                log::error!("Failed to serialize the snapshot: {e}");
                "{}".to_string()
            })
        });
        if let Ok(mut cache) = self.cached_json.lock() {
            *cache = (revision, json.clone());
        }
        json
    }
}

//! myTeamSpeak data and badge announcements.

use super::*;

impl Dispatcher {
    /// Stores the myTeamSpeak data a client uploaded with `updatemytsdata`.
    ///
    /// A TeamSpeak 6 client sends its signed badge blob here rather than in
    /// `clientinit`. The blob carries the badge UUIDs; a stock 3.13.9 extracts
    /// them and reports `client_signed_badges=<uuid,list>` and
    /// `client_badges=badges=<uuid,list>`, which is what the client draws.
    ///
    /// The same command carries `myts_avatar`, mapped to
    /// `client_myteamspeak_avatar`. It is accepted only for a connection whose
    /// account ID verified in `clientinit`; an unverified client cannot paint
    /// itself with someone else's account avatar.
    ///
    /// The certificate that accompanies the blob is not verified. Verifying it
    /// needs TeamSpeak's myTeamSpeak certificate chain, which this server does
    /// not carry; the client only reaches this point after a verified
    /// `authSign`, so the upload is at least tied to the account that signed in.
    pub(super) fn update_myts_data(&self, client_id: u16, command: &Command) -> u32 {
        let mut saw_blob = false;
        let mut ids: Vec<String> = Vec::new();
        let mut saw_avatar = false;
        let mut avatar = String::new();
        for (name, value) in &command.args {
            match *name {
                b"myts_signed_badge" => {
                    saw_blob = true;
                    for id in myts_badge_ids(value) {
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                }
                b"myts_avatar" => {
                    saw_avatar = true;
                    avatar = String::from_utf8_lossy(value).into_owned();
                }
                _ => {}
            }
        }
        self.world.with_state(|state| {
            let Some(client) = state.clients.get_mut(&client_id) else {
                return;
            };
            // No blob means the client did not speak about badges; leave
            // whatever was stored alone. An empty blob is a real "no badges".
            if saw_blob {
                let joined = ids.join(",");
                client.signed_badges = joined.clone();
                client.badges = format!("badges={joined}");
            }
            // An empty `myts_avatar` is a real "no avatar"; an absent one leaves
            // the stored value alone. Both are only meaningful for a verified
            // account.
            if saw_avatar && !client.myteamspeak_id.is_empty() {
                client.myteamspeak_avatar = avatar;
            }
        });
        0
    }

    /// Tells every client that this client's myTeamSpeak data changed.
    ///
    /// The uploading client is told directly as well as broadcast; the
    /// broadcast reaches it through the session channel, which may not be
    /// polled yet when the upload arrives during the join.
    pub fn announce_badges(&self, client_id: u16, out: &mut Vec<OutPacket>) {
        let client = self
            .world
            .with_state(|state| state.clients.get(&client_id).cloned());
        let Some(client) = client else {
            return;
        };
        let mut cmd = new_command("notifyclientupdated");
        cmd.arg("clid", client.id);
        cmd.arg("invokerid", client.id);
        cmd.arg("invokername", &client.nickname);
        cmd.arg("invokeruid", &client.uid);
        cmd.arg("client_myteamspeak_id", &client.myteamspeak_id);
        cmd.arg("client_myteamspeak_avatar", &client.myteamspeak_avatar);
        cmd.arg("client_badges", &client.badges);
        cmd.arg("client_signed_badges", &client.signed_badges);
        let packet = cmd.into_packet();
        out.push(packet.clone());
        self.world.broadcast(Some(client_id), &packet);
    }
}

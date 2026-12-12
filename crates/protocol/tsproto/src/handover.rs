//! The part of a connection's state that can be moved to another process.
//!
//! A server that restarts under a new binary wants the clients that are
//! already connected to stay connected. Handing the socket to the new
//! process is only half of it: the new process has to be able to decrypt what
//! the clients send and to encrypt what it sends back, and it has to continue
//! the packet numbering the clients already expect.
//!
//! What has to travel is therefore:
//!
//! * the negotiated session — the shared IV and the public key, which are
//!   what the per-packet keys are derived from;
//! * the packet numbering — the next id to send and the next id to expect,
//!   per packet type, because a client drops a packet whose id it did not
//!   expect;
//! * the packets that arrived out of order or in fragments, because they
//!   belong to a message the client is still waiting for.
//!
//! What does *not* have to travel is the key cache. The cache holds keys that
//! are derived from the shared IV, the packet type, the client id and the
//! generation id, so the new process can derive them again. Only the
//! generation id has to survive, and it is part of the packet numbering
//! already.
//!
//! The resend queue is not carried either. It holds packets that were sent
//! but not acknowledged; the new process will not resend them, and the client
//! will notice them as lost and recover. That is the same thing a client sees
//! when a packet is dropped on the wire, and it is cheaper than carrying the
//! queue: the queue holds encrypted packets whose ids and retries would have
//! to be reconstructed as well.

use std::net::SocketAddr;

use serde::{Deserialize, Serialize};

use crate::connection::{ConnectedParams, Connection};
use crate::resend::PartialPacketId;

/// The state of one connection, in a form another process can pick up.
///
/// This is what a handover passes from the old server to the new one. The
/// socket travels beside it, because the two belong together: the new
/// process has to read the same socket the old one read, or the clients'
/// packets go to a port nobody is listening on.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SessionState {
    /// The peer at the other end.
    pub peer: SocketAddr,
    /// The client's session id, the `clid` the protocol calls it.
    pub client_id: u16,
    /// The negotiated session.
    pub session: SessionKeys,
    /// The packet numbering, per packet type.
    pub numbering: Numbering,
    /// The packets that arrived out of order, per packet type.
    pub out_of_order: Vec<Vec<Vec<u8>>>,
    /// The fragments of a message that is still arriving, per packet type.
    pub fragments: Vec<Option<Vec<u8>>>,
}

/// The negotiated session of a connection.
///
/// The shared IV is what the per-packet keys are derived from, so it is the
/// one value the new process cannot do without: without it, every packet the
/// client sends fails the MAC check and the client is dropped.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SessionKeys {
    /// The client's id, which the packet keys are derived from together with
    /// the packet type and the shared IV.
    pub client_id: u16,
    /// The iv the two sides derived during the handshake.
    pub shared_iv: Vec<u8>,
    /// The mac used for unencrypted packets.
    pub shared_mac: [u8; 8],
    /// The client's public key.
    pub public_key: tsproto_types::crypto::EccKeyPubP256,
    /// Whether voice packets are encrypted.
    pub voice_encryption: bool,
}

/// The packet numbering of a connection.
///
/// The counters are per packet type, and each one carries the generation id
/// it belongs to. The generation id is what the per-packet keys are derived
/// from, so it has to travel with the counters.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Numbering {
    /// The next id to send, per packet type.
    pub outgoing: Vec<PartialPacketId>,
    /// The next id to expect, per packet type.
    pub incoming: Vec<PartialPacketId>,
}

impl SessionState {
    /// Takes the state out of a connection.
    ///
    /// The key cache is left behind: it is derived from the shared IV and the
    /// generation id, so the new process rebuilds it.
    pub fn export(connection: &Connection) -> Option<SessionState> {
        let params = connection.params.as_ref()?;
        let numbering = Numbering {
            outgoing: connection.codec.outgoing_p_ids.to_vec(),
            incoming: connection.codec.incoming_p_ids.to_vec(),
        };
        Some(SessionState {
            peer: connection.address,
            client_id: params.c_id,
            session: SessionKeys {
                client_id: params.c_id,
                shared_iv: params.shared_iv.clone(),
                shared_mac: params.shared_mac,
                public_key: params.public_key.clone(),
                voice_encryption: params.voice_encryption,
            },
            numbering,
            out_of_order: connection.codec.receive_queue.to_vec(),
            fragments: connection.codec.fragmented_queue.to_vec(),
        })
    }

    /// Puts the state back into a connection.
    ///
    /// The key cache starts empty. The first packet of each type rebuilds the
    /// entry for its generation, so nothing is lost but a little arithmetic.
    pub fn import(&self, connection: &mut Connection) {
        connection.params = Some(ConnectedParams {
            c_id: self.session.client_id,
            voice_encryption: self.session.voice_encryption,
            public_key: self.session.public_key.clone(),
            shared_iv: self.session.shared_iv.clone(),
            shared_mac: self.session.shared_mac,
            key_cache: Default::default(),
        });
        for (index, id) in self.numbering.outgoing.iter().enumerate() {
            if let Some(slot) = connection.codec.outgoing_p_ids.get_mut(index) {
                *slot = *id;
            }
        }
        for (index, id) in self.numbering.incoming.iter().enumerate() {
            if let Some(slot) = connection.codec.incoming_p_ids.get_mut(index) {
                *slot = *id;
            }
        }
        for (index, queue) in self.out_of_order.iter().enumerate() {
            if let Some(slot) = connection.codec.receive_queue.get_mut(index) {
                *slot = queue.clone();
            }
        }
        for (index, fragment) in self.fragments.iter().enumerate() {
            if let Some(slot) = connection.codec.fragmented_queue.get_mut(index) {
                *slot = fragment.clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_survives_a_round_trip_through_json() {
        // The numbering is what a client checks: a packet whose id it did not
        // expect is dropped, and the client waits for the gap.
        let state = SessionState {
            peer: "127.0.0.1:9987".parse().unwrap(),
            client_id: 7,
            session: SessionKeys {
                client_id: 7,
                shared_iv: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
                shared_mac: [9; 8],
                public_key: tsproto_types::crypto::EccKeyPrivP256::create().to_pub(),
                voice_encryption: true,
            },
            numbering: Numbering {
                outgoing: vec![PartialPacketId {
                    generation_id: 1,
                    packet_id: 42,
                }],
                incoming: vec![PartialPacketId {
                    generation_id: 1,
                    packet_id: 43,
                }],
            },
            out_of_order: vec![vec![vec![1, 2, 3]]],
            fragments: vec![Some(vec![4, 5])],
        };
        let text = serde_json::to_string(&state).expect("serialize");
        let back: SessionState = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(back.peer, state.peer);
        assert_eq!(back.client_id, state.client_id);
        assert_eq!(back.session.shared_iv, state.session.shared_iv);
        assert_eq!(back.numbering.outgoing[0].packet_id, 42);
        assert_eq!(back.numbering.incoming[0].packet_id, 43);
        assert_eq!(back.out_of_order[0][0], vec![1, 2, 3]);
        assert_eq!(back.fragments[0], Some(vec![4, 5]));
    }
}

use std::io::Cursor;
use std::task::Context;

use num_traits::ToPrimitive;
use omnom::WriteExt;
use tracing::warn;
use tsproto_packets::packets::*;

use crate::algorithms as algs;
use crate::connection::{Connection, Event, StreamItem};
use crate::resend::{PartialPacketId, Resender};
use crate::{Error, MAX_FRAGMENTS_LENGTH, MAX_QUEUE_LEN, Result};

/// Encodes outgoing packets.
///
/// This part does the compression, encryption and fragmentation.
#[derive(Clone, Debug, Default)]
pub struct PacketCodec {
    /// The next packet id that should be sent.
    ///
    /// This list is indexed by the `PacketType`, `PacketType::Init` is an
    /// invalid index.
    pub outgoing_p_ids: [PartialPacketId; 8],
    /// Used for incoming out-of-order packets.
    ///
    /// Only used for `Command` and `CommandLow` packets.
    pub receive_queue: [Vec<Vec<u8>>; 2],
    /// Used for incoming fragmented packets.
    ///
    /// Contains the accumulated data from fragmented packets, the header of the
    /// first packet is at the beginning, all other headers are stripped away.
    /// Only used for `Command` and `CommandLow` packets.
    pub fragmented_queue: [Option<Vec<u8>>; 2],
    /// The next packet id that is expected.
    ///
    /// Works like the `outgoing_p_ids`.
    pub incoming_p_ids: [PartialPacketId; 8],
}

impl PacketCodec {
    /// Handle a packet for a specific connection.
    ///
    /// This part does the defragmentation, decryption and decompression.
    pub fn handle_udp_packet(
        con: &mut Connection,
        cx: &mut Context,
        mut packet_data: Vec<u8>,
    ) -> Result<()> {
        let mut ack = false;

        let dir = if con.is_client {
            Direction::S2C
        } else {
            Direction::C2S
        };
        let packet = InPacket::new(dir, &packet_data);
        let p_type = packet.header().packet_type();
        let type_i = p_type.to_usize().unwrap();
        let id = packet.header().packet_id();
        let (in_recv_win, gen_id, cur_next, limit) = con.in_receive_window(p_type, id);

        con.resender
            .handle_loss_incoming(&packet, in_recv_win, cur_next);

        if let Some(params) = &con.params {
            if p_type == PacketType::Init {
                con.stream_items
                    .push_back(StreamItem::Error(Error::UnexpectedInitPacket));
                return Ok(());
            }
            if !con.is_client {
                let c_id = packet.header().client_id().unwrap();
                // Accept any client id for the first few acks
                let is_first_ack = gen_id == 0 && id <= 3 && p_type == PacketType::Ack;
                // Local change (litespeak): a stock TeamSpeak 3.6.2 client keeps
                // stamping client id 0 after `initserver` assigned it id 1, so
                // its acks for the first server packets (the fragments of
                // `notifycliententerview`) were rejected as wrong-client-id and
                // the server retransmitted until the connection timed out. 0 is
                // the unassigned value; a wrong *non-zero* id is still refused,
                // which is what stops one client from impersonating another.
                let unassigned = c_id == 0;
                if c_id != params.c_id && !is_first_ack && !unassigned {
                    con.stream_items
                        .push_back(StreamItem::Error(Error::WrongClientId(c_id)));
                    return Ok(());
                }
            }
        }

        // Ignore range for acks and audio packets
        if [
            PacketType::Ack,
            PacketType::AckLow,
            PacketType::Voice,
            PacketType::VoiceWhisper,
        ]
        .contains(&p_type)
            || in_recv_win
        {
            if !packet.header().flags().contains(Flags::UNENCRYPTED) {
                if p_type == PacketType::Ack && id == 1 && con.is_client {
                    // This is the ack packet for the clientinit, we take the
                    // initserver as ack instead.
                    return Ok(());
                }

                // The first ack of a client is fake-encrypted, and it can
                // arrive after `clientek` installed the shared parameters:
                // the two are separate datagrams and may be reordered. Try
                // the fake key for that ack on the server side too, not only
                // while the parameters are still missing; a real decrypt is
                // the fallback.
                let first_ack = p_type == PacketType::Ack && id <= 1;
                let new_content = if first_ack || con.params.is_none() {
                    match algs::decrypt_fake(&packet).or_else(|_| {
                        if let Some(params) = &mut con.params {
                            // Decrypt the packet
                            algs::decrypt(&packet, gen_id, &params.shared_iv, &mut params.key_cache)
                        } else {
                            // Failed to fake decrypt the packet
                            Err(Error::WrongMac {
                                p_type,
                                generation_id: gen_id,
                                packet_id: id,
                            })
                        }
                    }) {
                        Ok(r) => r,
                        Err(e) => {
                            con.stream_items.push_back(StreamItem::Error(e));
                            return Ok(());
                        }
                    }
                } else if let Some(params) = &mut con.params {
                    // Decrypt the packet
                    match algs::decrypt(&packet, gen_id, &params.shared_iv, &mut params.key_cache) {
                        Ok(r) => r,
                        Err(e) => {
                            con.stream_items.push_back(StreamItem::Error(e));
                            return Ok(());
                        }
                    }
                } else {
                    // Failed to fake decrypt the packet
                    con.stream_items
                        .push_back(StreamItem::Error(Error::WrongMac {
                            p_type,
                            generation_id: gen_id,
                            packet_id: id,
                        }));
                    return Ok(());
                };

                let start = packet.header().data().len();
                packet_data[start..].copy_from_slice(&new_content);
            } else if algs::must_encrypt(p_type) {
                // Check if it is ok for the packet to be unencrypted
                con.stream_items
                    .push_back(StreamItem::Error(Error::UnallowedUnencryptedPacket));
                return Ok(());
            }

            let packet = InPacket::new(dir, &packet_data);
            match p_type {
                PacketType::Command | PacketType::CommandLow => {
                    ack = true;

                    let commands = Self::handle_command_packet(con, packet_data)?;

                    // Be careful with command packets, they are guaranteed to
                    // be in the right order now.
                    for c in commands {
                        // Send again
                        let packet = InPacket::new(dir, &c);
                        let event = Event::ReceivePacket(&packet);
                        con.send_event(&event);

                        let item = match InCommandBuf::try_new(dir, c) {
                            Ok(c) => {
                                // initivexpand2 is the ack for the last init packet
                                if con.is_client
                                    && c.data().packet().content().starts_with(b"initivexpand2 ")
                                {
                                    Resender::ack_packet(con, cx, PacketType::Init, 4);
                                } else if con.is_client
                                    && c.data().packet().content().starts_with(b"initserver ")
                                {
                                    // initserver acks clientinit
                                    Resender::ack_packet(con, cx, PacketType::Command, 2);
                                } else if !con.is_client
                                    && c.data().packet().content().starts_with(b"clientek ")
                                {
                                    // clientek acks initivexpand2
                                    Resender::ack_packet(con, cx, PacketType::Command, 0);
                                }
                                StreamItem::Command(c)
                            }
                            Err(e) => return Err(Error::PacketParse("command", e)),
                        };
                        con.stream_items.push_back(item);
                    }
                }
                _ => {
                    if p_type == PacketType::Ping {
                        ack = true;
                    }
                    // Update packet ids
                    let in_ids = &mut con.codec.incoming_p_ids;
                    if p_type != PacketType::Init {
                        let (id, next_gen) = id.overflowing_add(1);
                        let generation_id = if next_gen { gen_id + 1 } else { gen_id };
                        in_ids[type_i] = PartialPacketId {
                            generation_id,
                            packet_id: id,
                        };
                    }

                    match packet.ack_packet() {
                        Ok(Some(ack_id)) => {
                            // Remove command packet from send queue if the fitting ack is received.
                            let p_type = if p_type == PacketType::Ack {
                                PacketType::Command
                            } else if p_type == PacketType::AckLow {
                                PacketType::CommandLow
                            } else if p_type == PacketType::Pong {
                                PacketType::Ping
                            } else {
                                p_type
                            };
                            Resender::ack_packet(con, cx, p_type, ack_id);
                        }
                        Ok(None) => {}
                        Err(e) => {
                            con.stream_items
                                .push_back(StreamItem::Error(Error::CreateAck(e)));
                            return Ok(());
                        }
                    }

                    // Send event after handling acks
                    let event = Event::ReceivePacket(&packet);
                    con.send_event(&event);

                    if p_type.is_voice() {
                        con.stream_items
                            .push_back(match InAudioBuf::try_new(dir, packet_data) {
                                Ok(r) => StreamItem::Audio(r),
                                Err(e) => StreamItem::Error(Error::PacketParse("audio", e)),
                            });
                    } else if p_type == PacketType::Init {
                        con.stream_items.push_back(if con.is_client {
                            match InS2CInitBuf::try_new(dir, packet_data) {
                                Ok(r) => StreamItem::S2CInit(r),
                                Err(e) => StreamItem::Error(Error::PacketParse("s2cinit", e)),
                            }
                        } else {
                            match InC2SInitBuf::try_new(dir, packet_data) {
                                Ok(r) => StreamItem::C2SInit(r),
                                Err(e) => StreamItem::Error(Error::PacketParse("c2sinit", e)),
                            }
                        });
                    }
                }
            }
        } else {
            // Send an ack for the case when it was lost
            if p_type == PacketType::Command || p_type == PacketType::CommandLow {
                ack = true;
                con.resender.handle_loss_resend_ack();
            }
            con.stream_items
                .push_back(StreamItem::Error(Error::NotInReceiveWindow {
                    id,
                    next: cur_next,
                    limit,
                    p_type,
                }));
        }

        // Send ack
        if ack {
            con.send_ack_packet(cx, OutAck::new(dir.reverse(), p_type, id))?;
        }

        Ok(())
    }

    /// Handle `Command` and `CommandLow` packets.
    ///
    /// They have to be handled in the right order.
    fn handle_command_packet(
        con: &mut Connection,
        mut packet_data: Vec<u8>,
    ) -> Result<Vec<Vec<u8>>> {
        let dir = if con.is_client {
            Direction::S2C
        } else {
            Direction::C2S
        };
        let mut packet = InPacket::new(dir, &packet_data);
        let header = packet.header();
        let p_type = header.packet_type();
        let mut id = header.packet_id();
        let type_i = p_type.to_usize().unwrap();
        let cmd_i = if p_type == PacketType::Command { 0 } else { 1 };
        let r_queue = &mut con.codec.receive_queue[cmd_i];
        let frag_queue = &mut con.codec.fragmented_queue[cmd_i];
        let in_ids = &mut con.codec.incoming_p_ids[type_i];
        // Local change (litespeak): a server window starting at 0 must still
        // accept tsproto's own client, whose first command is id 1. Treat that
        // one packet as the in-order start instead of queueing it behind a
        // packet that will never arrive.
        if p_type == PacketType::Command
            && in_ids.packet_id == 0
            && id == 1
            && r_queue.is_empty()
            && frag_queue.is_none()
        {
            *in_ids = PartialPacketId {
                generation_id: 0,
                packet_id: 1,
            };
        }
        let cur_next = in_ids.packet_id;
        if cur_next == id {
            // In order
            let mut packets = Vec::new();
            loop {
                // Update next packet id
                *in_ids = *in_ids + 1;

                let flags = packet.header().flags();
                let res_packet = if flags.contains(Flags::FRAGMENTED) {
                    if let Some(mut frag_queue) = frag_queue.take() {
                        // Last fragmented packet
                        frag_queue.extend_from_slice(packet.content());
                        let header = InPacket::new(dir, &frag_queue);
                        // Decompress
                        if header.header().flags().contains(Flags::COMPRESSED) {
                            let decompressed = quicklz::decompress(
                                &mut Cursor::new(header.content()),
                                crate::MAX_DECOMPRESSED_SIZE,
                            )
                            .map_err(Error::DecompressPacket)?;
                            let start = header.header().data().len();
                            frag_queue.truncate(start);
                            frag_queue.extend_from_slice(&decompressed);
                        }

                        Some(frag_queue)
                    } else {
                        // Enqueue
                        *frag_queue = Some(packet_data);
                        None
                    }
                } else if let Some(frag_queue) = frag_queue {
                    // The packet is fragmented
                    if frag_queue.len() < MAX_FRAGMENTS_LENGTH {
                        frag_queue.extend_from_slice(packet.content());
                        None
                    } else {
                        return Err(Error::MaxLengthExceeded("fragment queue"));
                    }
                } else {
                    // Decompress
                    if flags.contains(Flags::COMPRESSED) {
                        let decompressed = quicklz::decompress(
                            &mut Cursor::new(packet.content()),
                            crate::MAX_DECOMPRESSED_SIZE,
                        )
                        .map_err(Error::DecompressPacket)?;
                        let start = packet.header().data().len();
                        packet_data.truncate(start);
                        packet_data.extend_from_slice(&decompressed);
                    };
                    Some(packet_data)
                };
                if let Some(p) = res_packet {
                    packets.push(p);
                }

                // Check if there are following packets in the receive queue.
                id = id.wrapping_add(1);
                if let Some(pos) = r_queue
                    .iter()
                    .position(|p| InHeader::new(dir, p).packet_id() == id)
                {
                    packet_data = r_queue.remove(pos);
                    packet = InPacket::new(dir, &packet_data);
                } else {
                    break;
                }
            }

            Ok(packets)
        } else {
            // Out of order
            warn!(got = id, expected = cur_next, "Out of order command packet");
            let (limit, next_gen) = cur_next.overflowing_add(MAX_QUEUE_LEN);
            if (!next_gen && id >= cur_next && id < limit)
                || (next_gen && (id >= cur_next || id < limit))
            {
                r_queue.push(packet_data);
                Ok(vec![])
            } else {
                Err(Error::MaxLengthExceeded("command queue"))
            }
        }
    }

    pub fn encode_packet(con: &mut Connection, mut packet: OutPacket) -> Result<Vec<OutUdpPacket>> {
        let p_type = packet.header().packet_type();
        let type_i = p_type.to_usize().unwrap();

        // TODO Needed, commands should set their own flag?
        if (p_type == PacketType::Command || p_type == PacketType::CommandLow) && con.is_client {
            // Set newprotocol flag
            packet.flags(packet.header().flags() | Flags::NEWPROTOCOL);
        }

        let p_id = if p_type == PacketType::Init {
            PartialPacketId {
                generation_id: 0,
                packet_id: 0,
            }
        } else {
            con.codec.outgoing_p_ids[type_i]
        };
        // We fake encrypt the first command packet of the server (id 0) and the
        // first command packet of the client (id 1, clientek).
        let mut fake_encrypt = p_type == PacketType::Command
            && p_id.generation_id == 0
            && ((!con.is_client && p_id.packet_id == 0)
                || (con.is_client && p_id.packet_id == 1 && {
                    // Test if it is a clientek packet
                    packet.content().starts_with(b"clientek")
                }));
        // Also fake encrypt the first ack of the client, which is the response
        // for the initivexpand2 packet.
        fake_encrypt |= con.is_client
            && p_type == PacketType::Ack
            && p_id.generation_id == 0
            && p_id.packet_id == 0;

        // Local change (litespeak): a voice packet may ask to go unencrypted
        // by carrying the UNENCRYPTED flag. The server sets it when a channel's
        // codec encryption policy says plaintext. Upstream decided encryption
        // only from the connection-wide `voice_encryption`, so it encrypted
        // such a packet anyway and the policy never reached the wire.
        let requested_unencrypted =
            p_type.is_voice() && packet.header().flags().contains(Flags::UNENCRYPTED);

        // Get values from parameters
        let should_encrypt;
        let c_id;
        if let Some(params) = con.params.as_mut() {
            should_encrypt =
                algs::should_encrypt(p_type, params.voice_encryption) && !requested_unencrypted;
            c_id = params.c_id;
        } else {
            should_encrypt = algs::should_encrypt(p_type, false) && !requested_unencrypted;
            if should_encrypt {
                fake_encrypt = true;
            }
            c_id = 0;
        }

        // Client id for clients
        if con.is_client {
            packet.client_id(c_id);
        }

        if !should_encrypt && !fake_encrypt {
            packet.flags(packet.header().flags() | Flags::UNENCRYPTED);
            if let Some(params) = con.params.as_mut() {
                packet.mac().copy_from_slice(&params.shared_mac);
            }
        }

        // Compress and split packet
        let packets = if p_type == PacketType::Command || p_type == PacketType::CommandLow {
            algs::compress_and_split(con.is_client, packet)
        } else {
            // Set the inner packet id for voice packets
            if con.is_client && (p_type == PacketType::Voice || p_type == PacketType::VoiceWhisper)
            {
                (&mut packet.content_mut()[..2])
                    .write_be(con.codec.outgoing_p_ids[type_i].packet_id)
                    .unwrap();
            }

            vec![packet]
        };

        let packets = packets
            .into_iter()
            .map(|mut packet| -> Result<_> {
                // Get packet id
                let p_id = if p_type == PacketType::Init {
                    PartialPacketId {
                        generation_id: 0,
                        packet_id: 0,
                    }
                } else {
                    packet.packet_id(con.codec.outgoing_p_ids[type_i].packet_id);
                    con.codec.outgoing_p_ids[type_i]
                };

                // Encrypt if necessary
                if fake_encrypt {
                    algs::encrypt_fake(&mut packet)?;
                } else if should_encrypt {
                    // The params are set
                    let params = con.params.as_mut().unwrap();
                    algs::encrypt(
                        &mut packet,
                        p_id.generation_id,
                        &params.shared_iv,
                        &mut params.key_cache,
                    )?;
                }

                // Increment outgoing_p_ids
                let p_id = p_id + 1;
                if p_type != PacketType::Init {
                    con.codec.outgoing_p_ids[type_i] = p_id;
                }
                Ok(OutUdpPacket::new(p_id.generation_id, packet))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(packets)
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::net::SocketAddr;
    use std::task::{Context, Poll};

    use futures::task::noop_waker;
    use tokio::io::ReadBuf;
    use tsproto_packets::packets::{Direction, OutAck, PacketType};
    use tsproto_types::crypto::EccKeyPrivP256;

    use super::PacketCodec;
    use crate::Error;
    use crate::connection::{ConnectedParams, Connection, Socket, StreamItem};

    struct DummySocket;

    impl Socket for DummySocket {
        fn poll_recv_from(
            &self,
            _cx: &mut Context,
            _buf: &mut ReadBuf,
        ) -> Poll<io::Result<SocketAddr>> {
            Poll::Pending
        }

        fn poll_send_to(
            &self,
            _cx: &mut Context,
            _buf: &[u8],
            _target: SocketAddr,
        ) -> Poll<io::Result<usize>> {
            Poll::Pending
        }

        fn local_addr(&self) -> io::Result<SocketAddr> {
            Ok("127.0.0.1:1".parse().unwrap())
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
    }

    /// A server connection that has already assigned client id 1.
    fn server() -> Connection {
        let mut con = Connection::new(false, "127.0.0.1:1".parse().unwrap(), Box::new(DummySocket));
        let mut params =
            ConnectedParams::new(EccKeyPrivP256::create().to_pub(), vec![0; 20], [0; 8]);
        params.c_id = 1;
        con.params = Some(params);
        con
    }

    /// Feed an ack for server packet 4 with header packet id 5, past the
    /// first-ack grace window.
    fn ack(con: &mut Connection, client_id: u16) {
        let waker = noop_waker();
        let mut cx = Context::from_waker(&waker);
        let mut packet = OutAck::new(Direction::C2S, PacketType::Command, 4);
        packet.packet_id(5);
        packet.client_id(client_id);
        PacketCodec::handle_udp_packet(con, &mut cx, packet.into_vec()).unwrap();
    }

    fn wrong_client_id(con: &Connection) -> Option<u16> {
        con.stream_items.iter().find_map(|item| match item {
            StreamItem::Error(Error::WrongClientId(id)) => Some(*id),
            _ => None,
        })
    }

    /// A stock 3.6.2 client keeps client id 0 for a while after `initserver`.
    /// An ack outside the first-ack grace must still be accepted, and a wrong
    /// non-zero id must still be refused.
    #[test]
    fn an_unassigned_client_id_is_accepted() {
        // `Connection::new` creates the resender's tokio timers.
        let rt = runtime();
        let _guard = rt.enter();
        let mut con = server();
        ack(&mut con, 0);
        assert_eq!(wrong_client_id(&con), None);
    }

    #[test]
    fn a_mismatched_non_zero_client_id_is_still_rejected() {
        let rt = runtime();
        let _guard = rt.enter();
        let mut con = server();
        ack(&mut con, 2);
        assert_eq!(wrong_client_id(&con), Some(2));
    }

    fn wrong_mac(con: &Connection) -> bool {
        con.stream_items
            .iter()
            .any(|item| matches!(item, StreamItem::Error(Error::WrongMac { .. })))
    }

    /// A client's first ack is fake-encrypted. It can arrive after `clientek`
    /// installed the shared parameters, because the two are separate
    /// datagrams; a real decrypt then drops the session with a wrong MAC.
    #[test]
    fn a_fake_encrypted_first_ack_is_accepted_after_the_params_are_known() {
        let rt = runtime();
        let _guard = rt.enter();
        let mut con = server();
        let waker = noop_waker();
        let mut cx = Context::from_waker(&waker);
        let mut packet = OutAck::new(Direction::C2S, PacketType::Command, 0);
        crate::algorithms::encrypt_fake(&mut packet).unwrap();
        PacketCodec::handle_udp_packet(&mut con, &mut cx, packet.into_vec()).unwrap();
        assert!(
            !wrong_mac(&con),
            "a fake-encrypted first ack was real-decrypted after clientek"
        );
    }
}

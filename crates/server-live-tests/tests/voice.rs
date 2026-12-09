//! Voice reaches the other people in the channel.
//!
//! Voice is the reason the server exists, and it is also the easiest thing to
//! break invisibly: the packets are small, the client sends them continuously,
//! and a listener that never receives one simply hears silence. No error is
//! reported anywhere.
//!
//! These tests drive the relay directly rather than over a socket. The audio path
//! has no handshake-dependent state — it takes the packet the connection already
//! decoded and rewrites it — so a unit test can check exactly what a listener
//! would receive, including the `from` field that tells the client who spoke.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tsproto_packets::packets::{AudioData, CodecType, Direction, Flags, InPacket};

use litespeak_client::{ConnectParams, Handle};
use litespeak_server::commands::{Dispatcher, ServerConfig};
use litespeak_server::session::{relay_audio, relay_audio_with_flags};
use litespeak_server::world::{Channel, DEFAULT_CHANNEL, World};

/// A world with `speaker` and `listener` in one channel, and a third client in
/// another.
fn world_with_three_clients() -> (std::sync::Arc<World>, u16, u16, u16) {
    let world = World::new();
    let ids = world.with_state(|state| {
        let (speaker, speaker_db) =
            state.add_client("s".into(), "speaker".into(), String::new(), String::new());
        let (listener, listener_db) =
            state.add_client("l".into(), "listener".into(), String::new(), String::new());
        let (elsewhere, elsewhere_db) =
            state.add_client("e".into(), "elsewhere".into(), String::new(), String::new());

        // Whispering is gated on `i_client_whisper_power`, which a stock Guest
        // does not hold. These tests are about routing, so every fixture client
        // is given the power explicitly rather than being an admin.
        for (uid, database_id) in [("s", speaker_db), ("l", listener_db), ("e", elsewhere_db)] {
            state.database.insert(
                uid.into(),
                litespeak_server::store::StoredClient {
                    database_id,
                    uid: uid.into(),
                    nickname: uid.into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![litespeak_server::world::GUEST_SERVER_GROUP],
                    channel_group: litespeak_server::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: vec![(
                        litespeak_server::perm::known::i_client_whisper_power(),
                        75,
                        false,
                        false,
                    )],
                },
            );
        }

        let other = state.next_channel_id();
        state.channels.insert(
            other,
            Channel {
                id: other,
                name: "Other".into(),
                ..Channel::default_channel()
            },
        );
        state.clients.get_mut(&elsewhere).expect("client").channel = other;
        (speaker, listener, elsewhere)
    });
    (world, ids.0, ids.1, ids.2)
}

/// The listener receives the speaker's voice, tagged with the speaker's id.
#[test]
fn voice_reaches_the_listener_in_the_same_channel() {
    let (world, speaker, listener, _) = world_with_three_clients();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(listener, tx);
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    let audio = AudioData::C2S {
        id: 7,
        codec: CodecType::OpusVoice,
        data: &[1, 2, 3, 4],
    };
    relay_audio(&dispatcher, speaker, &audio);

    let packet = rx.try_recv().expect("the listener receives audio");
    let parsed = InPacket::try_new(Direction::S2C, packet.data())
        .expect("a valid server-to-client packet")
        .into_audio()
        .expect("an audio packet");

    match parsed.data() {
        AudioData::S2C {
            id,
            from,
            codec,
            data,
        } => {
            assert_eq!(*id, 7, "the voice frame id is preserved");
            assert_eq!(*from, speaker, "the listener must know who spoke");
            assert_eq!(*codec, CodecType::OpusVoice);
            assert_eq!(*data, &[1, 2, 3, 4], "the codec payload passes through");
        }
        other => panic!("expected channel voice, got {other:?}"),
    }
}

/// A channel over `min_clients_in_channel_before_forced_silence` is muted, and
/// one at the limit still carries voice.
///
/// The setting is the population a channel may reach *before* silence, so the
/// comparison is `>` and not `<`. Getting that backwards muted every normal
/// channel under the stock value of 100; this pins both sides of the boundary.
#[test]
fn voice_is_silenced_only_above_the_limit() {
    let (world, speaker, listener, _) = world_with_three_clients();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(listener, tx);
    // Two clients share the channel; the limit is one, so it is over.
    world.with_state(|state| {
        state.settings.min_clients_in_channel_before_forced_silence = 1;
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    let audio = AudioData::C2S {
        id: 2,
        codec: CodecType::OpusVoice,
        data: &[5, 6],
    };
    relay_audio(&dispatcher, speaker, &audio);
    assert!(
        rx.try_recv().is_err(),
        "a channel over the limit must be silent"
    );

    // Raising the limit to two makes it legal again: the channel holds two.
    world.with_state(|state| {
        state.settings.min_clients_in_channel_before_forced_silence = 2;
    });
    relay_audio(&dispatcher, speaker, &audio);
    assert!(
        rx.try_recv().is_ok(),
        "a channel at the limit was still silenced"
    );
}

/// A client in another channel hears nothing.
///
/// This is what makes channels mean anything: relaying to everyone would turn
/// every server into one open room.
#[test]
fn voice_does_not_cross_channels() {
    let (world, speaker, _, elsewhere) = world_with_three_clients();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(elsewhere, tx);
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    let audio = AudioData::C2S {
        id: 1,
        codec: CodecType::OpusVoice,
        data: &[9],
    };
    relay_audio(&dispatcher, speaker, &audio);

    assert!(
        rx.try_recv().is_err(),
        "a client in another channel must not hear this"
    );
}

/// A whisper reaches the client it names, and no one else.
///
/// The speaker names the target in the packet. The server resolves it and sends
/// the whisper to exactly those clients — reaching everyone in the channel would
/// turn a whisper into ordinary talk.
#[test]
fn a_whisper_reaches_only_the_client_it_names() {
    let (world, speaker, listener, elsewhere) = world_with_three_clients();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (other_tx, mut other_rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(listener, tx);
    world.register(elsewhere, other_tx);
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    let audio = AudioData::C2SWhisper {
        id: 1,
        codec: CodecType::OpusVoice,
        channels: Vec::new(),
        clients: vec![listener],
        data: &[1, 2],
    };
    relay_audio(&dispatcher, speaker, &audio);

    let packet = rx.try_recv().expect("the named client hears the whisper");
    let parsed = InPacket::try_new(Direction::S2C, packet.data())
        .expect("a valid server-to-client packet")
        .into_audio()
        .expect("an audio packet");
    match parsed.data() {
        AudioData::S2CWhisper { from, data, .. } => {
            assert_eq!(*from, speaker, "the listener must know who whispered");
            assert_eq!(*data, &[1, 2], "the codec payload passes through");
        }
        other => panic!("expected a whisper, got {other:?}"),
    }

    assert!(
        other_rx.try_recv().is_err(),
        "a client the whisper did not name must not hear it"
    );
}

/// A whisper to a channel reaches that channel, even one the speaker is not in.
///
/// This is what a channel whisper is for: talking to a room you are not standing
/// in without everyone else hearing it.
#[test]
fn a_whisper_reaches_a_named_channel() {
    let (world, speaker, _, elsewhere) = world_with_three_clients();
    let channel = world.with_state(|state| state.clients[&elsewhere].channel);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(elsewhere, tx);
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    let audio = AudioData::C2SWhisper {
        id: 1,
        codec: CodecType::OpusVoice,
        channels: vec![channel],
        clients: Vec::new(),
        data: &[3],
    };
    relay_audio(&dispatcher, speaker, &audio);

    assert!(
        rx.try_recv().is_ok(),
        "a client in the named channel hears the whisper"
    );
}

/// The speaker does not receive their own whisper back.
#[test]
fn the_speaker_does_not_hear_their_own_whisper() {
    let (world, speaker, listener, _) = world_with_three_clients();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(speaker, tx);
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    let audio = AudioData::C2SWhisper {
        id: 1,
        codec: CodecType::OpusVoice,
        channels: Vec::new(),
        clients: vec![listener, speaker],
        data: &[1],
    };
    relay_audio(&dispatcher, speaker, &audio);

    assert!(
        rx.try_recv().is_err(),
        "naming yourself must not echo your own voice"
    );
}

/// A group whisper reaches the members of the group, scoped to the channels.
#[test]
fn a_group_whisper_reaches_the_group_in_scope() {
    let (world, speaker, listener, elsewhere) = world_with_three_clients();
    // Put the listener in the server admin group and the speaker in the same
    // channel; the third client is elsewhere and not in the group.
    world.with_state(|state| {
        state
            .clients
            .get_mut(&listener)
            .expect("listener")
            .server_groups
            .push(litespeak_server::world::SERVER_ADMIN_GROUP);
        // Give the speaker the whisper power a group whisper needs.
        state.promote_to_admin(state.clients[&speaker].database_id);
        let _ = elsewhere;
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(listener, tx);
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    // `whisper_type` 0 is a server group, `target` 0 is all channels.
    let audio = AudioData::C2SWhisperNew {
        id: 1,
        codec: CodecType::OpusVoice,
        whisper_type: 0,
        target: 0,
        target_id: litespeak_server::world::SERVER_ADMIN_GROUP,
        data: &[5],
    };
    relay_audio(&dispatcher, speaker, &audio);

    assert!(
        rx.try_recv().is_ok(),
        "a member of the group hears the group whisper"
    );
}

/// A speaker without whisper power reaches nobody.
///
/// The check is the whole reason the server resolves the targets: without it any
/// client could whisper to any group it can name. A Guest has whisper power by
/// default, so this test takes it away to prove the check is actually read.
#[test]
fn a_speaker_without_whisper_power_cannot_whisper() {
    let world = World::new();
    let (speaker, listener) = world.with_state(|state| {
        let (speaker, _) =
            state.add_client("s".into(), "speaker".into(), String::new(), String::new());
        let (listener, _) =
            state.add_client("l".into(), "listener".into(), String::new(), String::new());
        // Strip whisper power from the Guest group every client starts in.
        let whisper = litespeak_server::perm::known::i_client_whisper_power();
        if let Some(group) = state
            .server_groups
            .iter_mut()
            .find(|g| g.id == litespeak_server::world::GUEST_SERVER_GROUP)
        {
            group.permissions.remove(&whisper);
        }
        (speaker, listener)
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(listener, tx);
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    let audio = AudioData::C2SWhisper {
        id: 1,
        codec: CodecType::OpusVoice,
        channels: Vec::new(),
        clients: vec![listener],
        data: &[1],
    };
    relay_audio(&dispatcher, speaker, &audio);

    assert!(
        rx.try_recv().is_err(),
        "a client with no whisper power must reach nobody"
    );
}

/// The speaker does not receive their own voice back.
///
/// A client plays what the server sends it, so echoing the speaker would double
/// their audio with a round-trip delay on top.
#[test]
fn the_speaker_does_not_hear_themselves() {
    let (world, speaker, _, _) = world_with_three_clients();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(speaker, tx);
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    let audio = AudioData::C2S {
        id: 1,
        codec: CodecType::OpusVoice,
        data: &[1],
    };
    relay_audio(&dispatcher, speaker, &audio);

    assert!(
        rx.try_recv().is_err(),
        "the speaker must not hear themselves"
    );
}

/// Mode 1 forces encryption off, so the relayed downlink is marked plaintext.
///
/// The flag is what the listener's encoder reads; without it mode 1 would still
/// send ciphertext and only the replies would claim encryption is off.
#[test]
fn mode_one_relays_voice_with_the_unencrypted_flag() {
    let (world, speaker, listener, _) = world_with_three_clients();
    world.with_state(|state| state.settings.codec_encryption_mode = 1);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(listener, tx);
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    let audio = AudioData::C2S {
        id: 7,
        codec: CodecType::OpusVoice,
        data: &[1, 2, 3, 4],
    };
    relay_audio_with_flags(&dispatcher, speaker, &audio, false);

    let packet = rx.try_recv().expect("the listener receives audio");
    assert!(
        packet.header().flags().contains(Flags::UNENCRYPTED),
        "mode 1 must mark the relayed packet unencrypted"
    );
    let parsed = InPacket::try_new(Direction::S2C, packet.data())
        .expect("a valid server-to-client packet")
        .into_audio()
        .expect("an audio packet");
    match parsed.data() {
        AudioData::S2C { data, .. } => {
            assert_eq!(*data, &[1, 2, 3, 4], "the codec payload passes through");
        }
        other => panic!("expected channel voice, got {other:?}"),
    }
}

/// Mode 2 forces encryption on, so the downlink carries no plaintext flag.
#[test]
fn mode_two_relays_voice_encrypted() {
    let (world, speaker, listener, _) = world_with_three_clients();
    world.with_state(|state| state.settings.codec_encryption_mode = 2);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(listener, tx);
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    let audio = AudioData::C2S {
        id: 3,
        codec: CodecType::OpusVoice,
        data: &[5, 6],
    };
    relay_audio_with_flags(&dispatcher, speaker, &audio, false);

    let packet = rx.try_recv().expect("the listener receives audio");
    assert!(
        !packet.header().flags().contains(Flags::UNENCRYPTED),
        "mode 2 must leave the relayed packet for the encoder to encrypt"
    );
}

/// Mode 2 refuses an uplink that arrived with the plaintext flag.
///
/// Relaying it would decrypt/re-encrypt with the server's key and make the
/// forced-on mode look enforced while accepting plaintext from the speaker.
#[test]
fn mode_two_refuses_an_unencrypted_uplink() {
    let (world, speaker, listener, _) = world_with_three_clients();
    world.with_state(|state| state.settings.codec_encryption_mode = 2);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(listener, tx);
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    let audio = AudioData::C2S {
        id: 4,
        codec: CodecType::OpusVoice,
        data: &[7],
    };
    relay_audio_with_flags(&dispatcher, speaker, &audio, true);

    assert!(
        rx.try_recv().is_err(),
        "mode 2 must not relay an unencrypted uplink"
    );
}

/// Mode 0 lets each channel decide. Both sides of the flag are pinned: the
/// reply and the wire have to agree with `channel_codec_is_unencrypted`.
#[test]
fn mode_zero_follows_the_channel_policy() {
    let (world, speaker, listener, _) = world_with_three_clients();
    world.with_state(|state| state.settings.codec_encryption_mode = 0);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(listener, tx);
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    let audio = AudioData::C2S {
        id: 8,
        codec: CodecType::OpusVoice,
        data: &[9],
    };

    // The default channel is unencrypted by default.
    world.with_state(|state| {
        state
            .channels
            .get_mut(&DEFAULT_CHANNEL)
            .expect("default channel")
            .is_unencrypted = true;
    });
    relay_audio_with_flags(&dispatcher, speaker, &audio, false);
    let packet = rx.try_recv().expect("audio reaches the listener");
    assert!(
        packet.header().flags().contains(Flags::UNENCRYPTED),
        "an unencrypted channel must relay plaintext"
    );

    world.with_state(|state| {
        state
            .channels
            .get_mut(&DEFAULT_CHANNEL)
            .expect("default channel")
            .is_unencrypted = false;
    });
    relay_audio_with_flags(&dispatcher, speaker, &audio, false);
    let packet = rx.try_recv().expect("audio reaches the listener");
    assert!(
        !packet.header().flags().contains(Flags::UNENCRYPTED),
        "an encrypted channel must leave encryption to the encoder"
    );

    // An encrypted channel also refuses a plaintext uplink, not only mode 2.
    relay_audio_with_flags(&dispatcher, speaker, &audio, true);
    assert!(
        rx.try_recv().is_err(),
        "an encrypted channel must not relay an unencrypted uplink"
    );
}

// ── live probe ──────────────────────────────────────────────────────────────
//
// The unit tests above pin the relay's decision. These drive two real
// `litespeak-client` sessions against an in-process server and read the actual
// datagrams on their way to the listener, so the flag is checked after the
// encoder has run rather than only where it was set.

/// A server whose world is configured before the first client joins.
async fn spawn_server(mode: u32, channel_unencrypted: bool) -> SocketAddr {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
    let world = World::new();
    world.with_state(|state| {
        state.settings.codec_encryption_mode = mode;
        state
            .channels
            .get_mut(&DEFAULT_CHANNEL)
            .expect("default channel")
            .is_unencrypted = channel_unencrypted;
    });
    let config = ServerConfig::default();

    let udp = socket.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming, _finished| {
            let udp = socket.clone();
            let world = world.clone();
            let config = config.clone();
            tokio::spawn(async move {
                let _ = litespeak_server::session::serve(udp, peer, addr, incoming, world, config)
                    .await;
            });
        })
        .await;
    });

    addr
}

/// A UDP relay that records the `UNENCRYPTED` flag of every voice packet the
/// server sends the listener, before forwarding it.
///
/// The listener connects to this address instead of the server, so what is
/// recorded here is the datagram the client parses — after encryption and the
/// shared-MAC rewrite, not the packet `relay_audio` built.
async fn spawn_capture_proxy(target: SocketAddr) -> (SocketAddr, Arc<Mutex<Vec<bool>>>) {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("proxy bind"));
    let address = socket.local_addr().expect("proxy address");
    let captured = Arc::new(Mutex::new(Vec::new()));
    let frames = captured.clone();

    let udp = socket.clone();
    tokio::spawn(async move {
        let mut client: Option<SocketAddr> = None;
        loop {
            let mut datagram = vec![0u8; 1500];
            let Ok((len, from)) = udp.recv_from(&mut datagram).await else {
                break;
            };

            if from == target {
                if let Ok(packet) = InPacket::try_new(Direction::S2C, &datagram[..len])
                    && packet.header().packet_type().is_voice()
                {
                    frames
                        .lock()
                        .expect("proxy capture")
                        .push(packet.header().flags().contains(Flags::UNENCRYPTED));
                }
                if let Some(peer) = client {
                    let _ = udp.send_to(&datagram[..len], peer).await;
                }
            } else {
                client = Some(from);
                let _ = udp.send_to(&datagram[..len], target).await;
            }
        }
    });

    (address, captured)
}

fn connect(addr: SocketAddr, nickname: &str) -> Handle {
    Handle::create(ConnectParams {
        address: addr.to_string(),
        nickname: nickname.to_string(),
        ..Default::default()
    })
    .expect("the handle starts")
}

/// Waits until both sessions have joined and can see each other.
async fn wait_joined(handles: &[&Handle]) {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        for handle in handles {
            for _ in handle.drain_events() {}
        }
        let snapshots: Vec<_> = handles.iter().map(|handle| handle.snapshot()).collect();
        if snapshots
            .iter()
            .all(|snapshot| snapshot.connected && snapshot.users.len() >= 2)
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the clients never joined: {:?}",
            snapshots
                .iter()
                .map(|s| s
                    .users
                    .iter()
                    .map(|u| u.nickname.clone())
                    .collect::<Vec<_>>())
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// One 20 ms frame of a 440 Hz sine, the tone a decoded voice packet should
/// still contain.
fn sine_frame(offset: usize) -> Vec<i16> {
    (0..litespeak_client::FRAME_SAMPLES)
        .map(|index| {
            let seconds = (offset + index) as f32 / 48_000.0;
            let sample = (seconds * 440.0 * std::f32::consts::TAU).sin();
            (sample * 10_000.0) as i16
        })
        .collect()
}

/// Runs one scenario: two core sessions, a sine from the speaker, and a check
/// of both what the listener decoded and what the wire said.
async fn probe(mode: u32, channel_unencrypted: bool, expect_unencrypted: bool) {
    let server = spawn_server(mode, channel_unencrypted).await;
    let (proxy, captured) = spawn_capture_proxy(server).await;
    let speaker = connect(server, "speaker");
    let listener = connect(proxy, "listener");

    wait_joined(&[&speaker, &listener]).await;

    let mut samples = vec![0i16; litespeak_client::FRAME_SAMPLES];
    let mut offset = 0usize;
    let mut sent = 0usize;
    let mut total = 0usize;
    let mut peak = 0i16;

    // Feed the tone in real time while draining the listener, so the audio
    // engine sees the same 20 ms cadence a shell would produce.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if sent < 40 {
            speaker.inner().push_capture(&sine_frame(offset));
            offset += litespeak_client::FRAME_SAMPLES;
            sent += 1;
        }

        let read = listener.inner().read_playback(&mut samples);
        if read > 0 {
            total += read;
            peak = peak.max(samples[..read].iter().map(|s| s.abs()).max().unwrap_or(0));
        }
        if total > 0 && peak > 100 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no decoded tone arrived: {total} samples, peak {peak} \
             (mode {mode}, channel unencrypted {channel_unencrypted})"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let voice: Vec<bool> = captured.lock().expect("proxy capture").clone();
    assert!(
        !voice.is_empty(),
        "the listener received no voice datagrams (mode {mode})"
    );
    assert!(
        voice.iter().all(|flag| *flag == expect_unencrypted),
        "wire flag is wrong for mode {mode}, channel unencrypted \
         {channel_unencrypted}: {voice:?}"
    );
}

/// The codec encryption mode reaches the wire, not only the replies.
///
/// Mode 1 must relay plaintext (flag set), mode 2 must relay ciphertext (flag
/// clear), and mode 0 must follow each channel's `is_unencrypted`. The listener
/// is a real `litespeak-client` session, so a wrong flag also shows up as audio
/// the client refuses to play.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn codec_encryption_mode_is_enforced_on_the_wire() {
    let _ = env_logger::builder().is_test(true).try_init();

    // Mode 0: the channel says plaintext, then ciphertext.
    probe(0, true, true).await;
    probe(0, false, false).await;
    // Mode 1 overrides an encrypted channel to plaintext.
    probe(1, false, true).await;
    // Mode 2 overrides a plaintext channel to ciphertext.
    probe(2, true, false).await;
}

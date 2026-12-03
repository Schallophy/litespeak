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

use tsproto_packets::packets::{AudioData, CodecType, Direction, InPacket};

use litespeak_server::commands::{Dispatcher, ServerConfig};
use litespeak_server::session::relay_audio;
use litespeak_server::world::{Channel, World};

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
        for (uid, database_id) in [
            ("s", speaker_db),
            ("l", listener_db),
            ("e", elsewhere_db),
        ] {
            state.database.insert(
                uid.into(),
                litespeak_server::store::StoredClient {
                    database_id,
                    uid: uid.into(),
                    nickname: uid.into(),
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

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
        let (speaker, _) =
            state.add_client("s".into(), "speaker".into(), String::new(), String::new());
        let (listener, _) =
            state.add_client("l".into(), "listener".into(), String::new(), String::new());
        let (elsewhere, _) =
            state.add_client("e".into(), "elsewhere".into(), String::new(), String::new());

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

/// A whisper is not relayed.
///
/// A whisper names its own targets. Passing one through unchanged would let a
/// speaker reach clients the server never checked they were allowed to reach, so
/// the packet is dropped until permissions can decide.
#[test]
fn whisper_is_not_relayed() {
    let (world, speaker, listener, _) = world_with_three_clients();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(listener, tx);
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    let audio = AudioData::C2SWhisper {
        id: 1,
        codec: CodecType::OpusVoice,
        channels: vec![1],
        clients: vec![listener],
        data: &[1],
    };
    relay_audio(&dispatcher, speaker, &audio);

    assert!(rx.try_recv().is_err(), "whisper must not be relayed yet");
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

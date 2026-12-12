//! Writing command bodies without the `&dyn Display` dance.
//!
//! `OutCommand::write_arg` takes `&dyn Display`, so every call site has to write
//! `&` in front of its value — and a string literal then needs `&"text"`, which
//! reads badly and is easy to get wrong. This trait takes the value by generic
//! parameter and borrows it internally, so the call sites say what they mean.
//!
//! It is a convenience, not a protocol layer: the wire format is entirely
//! `write_arg`'s.

use std::fmt;

use tsproto_packets::packets::{Direction, Flags, OutCommand, PacketType};

pub trait WriteArg {
    /// Writes one `name=value` argument.
    fn arg(&mut self, name: &str, value: impl fmt::Display) -> &mut Self;
}

impl WriteArg for OutCommand {
    fn arg(&mut self, name: &str, value: impl fmt::Display) -> &mut Self {
        self.write_arg(name, &value);
        self
    }
}

/// Starts a server-to-client command body.
pub fn command(name: &str) -> OutCommand {
    OutCommand::new(Direction::S2C, Flags::empty(), PacketType::Command, name)
}

/// Starts a server-to-client command body that travels in a **low** packet.
///
/// The protocol declarations mark a message `low` when it must be sent in a
/// `CommandLow` packet, and the client's parser enforces it: a message
/// declared low that arrives as an ordinary command is dropped with
/// `WrongPacketType`, so a poke sent the ordinary way never reaches anyone.
/// Two notifications are declared low — `notifyclientpoke` and
/// `notifychanneledited` — and they have to be written with this one.
pub fn command_low(name: &str) -> OutCommand {
    OutCommand::new(Direction::S2C, Flags::empty(), PacketType::CommandLow, name)
}

/// Starts a reply that carries **no command name** on the wire.
///
/// A `response=true` message declared without a `notify` name is answered as a
/// bare argument list. It cannot simply be written as `name=value name=value`:
/// `CommandParser::new` reads the leading alphanumeric run as the command name,
/// so the first argument would be swallowed and the reply would be missing a
/// required field. A leading space makes the name empty and every argument
/// survives — which is exactly how a real server sends these.
pub fn nameless() -> OutCommand {
    let mut cmd = command("");
    // The body must start with a separator for the parser to see an empty name.
    cmd.0.data_mut().push(b' ');
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A low-priority notification has to travel in a `CommandLow` packet.
    ///
    /// The client's generated parser enforces the packet type a message is
    /// declared with: `notifyclientpoke` and `notifychanneledited` are declared
    /// low, so a copy sent as an ordinary command is dropped with
    /// `WrongPacketType`. That is a silent failure — the server logs the packet
    /// as sent, the client never reports it, and a poke simply does nothing.
    /// The two writers are pinned here so the ordinary one is never used for
    /// a low message again.
    #[test]
    fn the_low_writer_marks_the_packet_low() {
        let low = command_low("notifyclientpoke");
        assert_eq!(
            low.0.header().packet_type(),
            PacketType::CommandLow,
            "a low message was written as an ordinary command"
        );
    }

    #[test]
    fn the_ordinary_writer_marks_the_packet_ordinary() {
        let ordinary = command("notifyclientpoke");
        assert_eq!(
            ordinary.0.header().packet_type(),
            PacketType::Command,
            "the ordinary writer changed its packet type"
        );
    }
}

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

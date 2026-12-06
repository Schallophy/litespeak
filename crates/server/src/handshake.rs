//! The server side of the TS3 handshake.
//!
//! The client half lives in `vendor/tsclientlib/tsproto/src/client.rs` and is
//! written from the client's point of view: it waits for `Init1`, solves the RSA
//! puzzle, sends `Init4`, and parses `initivexpand2`. The server does the mirror
//! image, and none of that existed — `TestConnection` skips the handshake by
//! calling `set_connected` directly.
//!
//! # The exchange
//!
//! ```text
//!   client                          server
//!   Init0  version, ts, random0  ->
//!                                  <-  Init1  random1, random0_r
//!   Init2  version, random1, r0r ->
//!                                  <-  Init3  x, n, level, random2   (RSA puzzle)
//!   Init4  y, alpha, omega, ip    ->
//!                                  <-  initivexpand2  l, beta, omega, proof
//!   clientinitiv alpha, omega     ->
//!                                  <-  initivexpand2 (the client's proof)
//!   clientek ek, proof            ->
//!                                  <-  clientinit / initserver
//! ```
//!
//! This module covers up to the point where both sides hold the same
//! [`ConnectedParams`]; `clientinit` and everything above it is the session's.
//!
//! # What the server has to do that the client does not
//!
//! * **Generate the RSA puzzle.** `x`, `n` and `level` are the server's choice;
//!   the client solves `y = x^(2^level) mod n`. The server only has to produce a
//!   puzzle it can check, and the check is the same modular exponentiation.
//! * **Build the licence.** `l` is a real licence blob signed by the server's key,
//!   and `proof` is that signature. `tsproto::license::LicenseBuilder` is the
//!   builder, so this is not reverse engineering.
//! * **Choose `beta`.** 54 bytes on the AES-256/SHA-512 mode, 10 on
//!   AES-128/SHA-256. The length decides the shared IV length, and therefore
//!   every later packet.
//! * **Pick a client id.** It goes into `ConnectedParams::c_id` and every
//!   outgoing packet header; the client checks it on every packet after the
//!   handshake.

use std::net::SocketAddr;

use base64::prelude::*;
use num_bigint::BigUint;
use rand::RngExt;
use tsproto::algorithms as algs;
use tsproto::connection::ConnectedParams;

use tsproto_packets::commands::{CommandItem, CommandParser};
use tsproto_packets::packets::InC2SInit;
use tsproto_packets::packets::{
    Direction, Flags, OutCommand, OutPacket, OutS2CInit1, OutS2CInit3, PacketType,
};
use tsproto_types::crypto::{EccKeyPrivEd25519, EccKeyPrivP256, EccKeyPubP256};

/// How many bits of work the RSA puzzle asks the client for.
///
/// The official client accepts anything up to ten million; this is the value a
/// stock server uses, and a higher one only slows the client down.
const PUZZLE_LEVEL: u32 = 10000;

/// The `beta` length for the AES-256/SHA-512 mode.
///
/// The other mode is 10 bytes. Both are accepted by this project's client, and
/// the length is the one thing that has to agree between the two sides: the IV is
/// `alpha ‖ beta`, so a mismatch makes every later packet fail its MAC.
const BETA_LEN: usize = 54;

#[derive(Debug, thiserror::Error)]
pub enum HandshakeError {
    #[error("the client sent {0} when it should have sent {1}")]
    UnexpectedStep(u8, &'static str),
    /// The client sent `Init4` for a puzzle this session never issued.
    ///
    /// A retransmission that arrived after the session which sent `Init3`
    /// ended. The caller answers with a fresh `Init3` instead of ending the
    /// connection.
    #[error("the client sent Init4 for a puzzle this session never issued")]
    PuzzleMissing,
    #[error("the init packet could not be parsed: {0}")]
    Parse(#[source] tsproto_packets::Error),
    #[error("the RSA puzzle solution is wrong")]
    WrongPuzzle,
    #[error("the client's key proof does not verify: {0}")]
    BadClientProof(#[source] tsproto_types::crypto::Error),
    #[error("initivexpand2 is missing the `{0}` argument")]
    MissingArgument(&'static str),
    #[error("`{0}` is not valid base64: {1}")]
    BadBase64(&'static str, #[source] base64::DecodeError),
    #[error("`{0}` is not a valid key: {1}")]
    BadKey(&'static str, #[source] Box<tsproto_types::crypto::Error>),
    #[error("building the licence failed: {0}")]
    License(#[source] tsproto::license::Error),
    #[error("the client's `ek` is not a point on the curve")]
    BadEphemeralKey,
}

/// What answering `Init4` yields.
///
/// Note what is *not* here: the shared IV. The client picks its ephemeral key
/// only after it has seen `initivexpand2`, so the IV cannot be computed until
/// `clientek` arrives. The reply has to go out first, and [`Handshake`] keeps
/// what it needs for the second half.
pub struct HandshakeResult {
    /// The `initivexpand2` command to send back.
    pub reply: OutPacket,
    /// The client's long-term public key, which identifies the connection.
    pub client_key: EccKeyPubP256,
}

/// The values that are known after `Init4` but before `clientek`.
struct PendingIv {
    /// The client's half of the IV, from `clientinitiv`.
    alpha: [u8; 10],
    /// The server's half, sent in `initivexpand2`.
    beta: [u8; BETA_LEN],
    /// The private key the licence chain derives to.
    derived: EccKeyPrivEd25519,
    /// The client's long-term key, which signs `clientek`'s proof.
    client_key: EccKeyPubP256,
}

/// The server half of one handshake.
///
/// Held between packets because each step depends on the previous one: `Init1`
/// echoes a value from `Init0`, `Init3` carries the puzzle the client solves, and
/// the shared IV is derived from values exchanged on both sides.
pub struct Handshake {
    /// The server's long-term identity. Its public half is `omega` in
    /// `initivexpand2`, and its private half signs the licence.
    private_key: EccKeyPrivP256,
    /// The puzzle the client has to solve.
    puzzle: Option<Puzzle>,
    /// Values exchanged in `Init4`, kept until `clientek` closes the exchange.
    pending: Option<PendingIv>,
    /// The address the client's packets come from, for the `ip` argument.
    client_addr: SocketAddr,
    /// This server's own root key, the start of the licence chain.
    root: EccKeyPrivEd25519,
}

/// The RSA puzzle: the client must return `x^(2^level) mod n`.
struct Puzzle {
    x: [u8; 64],
    n: [u8; 64],
    level: u32,
}

impl Handshake {
    /// Starts a handshake for a client at `addr` with a fresh identity.
    ///
    /// The identity is what the client stores as the server's UID, so a real
    /// server uses one key for its whole lifetime; [`Self::with_identity`] is
    /// how a caller supplies it. This constructor exists for tests and for a
    /// throwaway server, where a new UID per connection is harmless.
    pub fn new(client_addr: SocketAddr) -> Self {
        Self::with_identity(client_addr, EccKeyPrivP256::create())
    }

    /// Starts a handshake using an identity the caller owns.
    ///
    /// `private_key` signs `initivexpand2`'s licence and is what a client
    /// remembers as the server's key. Generating it per connection makes the
    /// server look like a different server on every connect, which is why the
    /// long-running server passes one in.
    pub fn with_identity(client_addr: SocketAddr, private_key: EccKeyPrivP256) -> Self {
        Self {
            private_key,
            puzzle: None,
            pending: None,
            client_addr,
            root: EccKeyPrivEd25519::create(),
        }
    }

    /// The server's public identity, which the client stores as the server key.
    pub fn public_key(&self) -> tsproto_types::crypto::EccKeyPubP256 {
        self.private_key.to_pub()
    }

    /// Answers `Init0` with `Init1`.
    ///
    /// `Init1` echoes `random0` reversed and carries a fresh `random1` that the
    /// client sends back in `Init2`. Both values are opaque; the echo is what
    /// proves the packet reached the client that sent `Init0`.
    pub fn answer_init0(&self, random0: &[u8; 4]) -> OutPacket {
        let random1: [u8; 16] = rand::rng().random();
        let mut random0_r = *random0;
        random0_r.reverse();
        OutS2CInit1::new(&random1, random0_r)
    }

    /// Builds the puzzle and answers `Init2` with `Init3`.
    ///
    /// The puzzle is `y = x^(2^level) mod n`; the server keeps `x`, `n` and
    /// `level` so it can check the answer in [`Self::answer_init4`]. `x` and `n`
    /// are 64-byte big-endian, and `level` is capped because a client refuses
    /// anything above ten million.
    pub fn answer_init2(&mut self) -> OutPacket {
        // A 512-bit modulus with its top bit set, and a random base below it.
        //
        // The low bit must be set: an RSA modulus is odd, and a TeamSpeak 6
        // client rejects an even one while solving the puzzle — its log says
        // `Error solving puzzle 16` and it never sends `Init4`, so the server
        // retransmits `Init3` until the 30 s timeout. A stock 3.13.9 always
        // sends the same odd 512-bit modulus; ours is fresh per handshake, so
        // the low bit has to be forced instead of relying on the random fill.
        let mut n = [0u8; 64];
        rand::rng().fill(&mut n);
        n[0] |= 0x80;
        n[63] |= 0x01;
        let mut x = [0u8; 64];
        rand::rng().fill(&mut x);
        x[0] &= 0x7f;

        let random2: [u8; 100] = rand::rng().random();
        self.puzzle = Some(Puzzle {
            x,
            n,
            level: PUZZLE_LEVEL,
        });
        OutS2CInit3::new(&x, &n, PUZZLE_LEVEL, &random2)
    }

    /// Checks `Init4` and produces `initivexpand2`.
    ///
    /// The server verifies the puzzle solution, builds a licence signed by its
    /// own key, and derives the ephemeral key the client will use for the shared
    /// secret. The IV itself has to wait for `clientek`: the client chooses its
    /// ephemeral key after reading this reply.
    pub fn answer_init4(&mut self, init: &InC2SInit) -> Result<HandshakeResult, HandshakeError> {
        let data = init.data();
        let tsproto_packets::packets::C2SInitData::Init4 {
            x,
            n,
            level,
            y,
            command,
            ..
        } = data
        else {
            return Err(HandshakeError::UnexpectedStep(
                init.data().get_step(),
                "Init4",
            ));
        };

        // The puzzle the client solved has to be the one this server sent.
        //
        // `None` here means the client retransmitted its `Init4` after the
        // session that sent `Init3` had already ended — the socket routes a
        // peer's datagrams to one session, and the client's retry arrives just
        // after the old one finished. Refusing the packet dropped the
        // connection; the caller sends a fresh `Init3` instead, and the client
        // solves the new puzzle and continues. See `answer_init4`'s caller.
        let puzzle = self.puzzle.take().ok_or(HandshakeError::PuzzleMissing)?;
        if **x != puzzle.x || **n != puzzle.n || *level != puzzle.level {
            return Err(HandshakeError::WrongPuzzle);
        }
        let expected = BigUint::from_bytes_be(&x[..]).modpow(
            &(BigUint::from(1u8) << *level),
            &BigUint::from_bytes_be(&n[..]),
        );
        if expected != BigUint::from_bytes_be(&y[..]) {
            return Err(HandshakeError::WrongPuzzle);
        }

        // `command` is the `clientinitiv alpha=… omega=…` the client sent in the
        // same packet. It carries the client's public key and its half of the IV.
        let (alpha, client_key) = parse_clientinitiv(command)?;

        // The server's half: a licence chain that ends at an ephemeral key the
        // client can derive, signed by the long-term key.
        let licence = crate::licence::build(&self.root);
        let proof = self.private_key.clone().sign(&licence.bytes);
        let beta: [u8; BETA_LEN] = rand::rng().random();

        let mut cmd = OutCommand::new(
            Direction::S2C,
            Flags::empty(),
            PacketType::Command,
            "initivexpand2",
        );
        // Field order matches a live 3.13.9: the official client parses this
        // positionally and rejects a packet missing `tvd`/`time` with
        // "parameter not found".
        cmd.write_arg("l", &BASE64_STANDARD.encode(&licence.bytes));
        cmd.write_arg("beta", &BASE64_STANDARD.encode(beta));
        cmd.write_arg("omega", &self.private_key.to_pub().to_ts());
        cmd.write_arg("ot", &1);
        cmd.write_arg("proof", &BASE64_STANDARD.encode(&proof));
        cmd.write_arg("tvd", &"");
        cmd.write_arg(
            "time",
            &time::OffsetDateTime::now_utc().unix_timestamp(),
        );
        // The root the chain starts from. Without it our own client falls back
        // to TeamSpeak's key and refuses a chain this server signed. A stock
        // 3.13.9 does not send this field; it is appended after the official
        // ones so a client that ignores unknown names still parses the packet.
        cmd.write_arg("root", &BASE64_STANDARD.encode(licence.root.0 .0));
        let ip = self.client_addr.ip();
        cmd.write_arg(
            "ip",
            &if tsproto::utils::is_global_ip(&ip) {
                ip.to_string()
            } else {
                String::new()
            },
        );

        self.pending = Some(PendingIv {
            alpha,
            beta,
            derived: licence.derived,
            client_key: client_key.clone(),
        });

        Ok(HandshakeResult {
            reply: cmd.into_packet(),
            client_key,
        })
    }

    /// Verifies `clientek` and derives the shared IV.
    ///
    /// This is the last step: the client sends the ephemeral key it chose and a
    /// signature over it, and both sides can now compute the same secret. The
    /// signature is what stops a middlebox from substituting a key.
    pub fn answer_clientek(&mut self, command: &[u8]) -> Result<ConnectedParams, HandshakeError> {
        let pending = self
            .pending
            .take()
            .ok_or(HandshakeError::UnexpectedStep(0, "initivexpand2 first"))?;
        let (ek, proof) = parse_clientek(command)?;

        // The proof is the client's long-term key over `ek ‖ beta`, which binds
        // the ephemeral key to the identity that sent `clientinitiv`.
        let mut signed = Vec::with_capacity(32 + pending.beta.len());
        signed.extend_from_slice(&ek);
        signed.extend_from_slice(&pending.beta);
        pending
            .client_key
            .verify(&signed, &proof)
            .map_err(HandshakeError::BadClientProof)?;

        // `ek` is the client's ephemeral *public* key, compressed. The server's
        // private half comes from the licence chain, so the shared secret is the
        // same point the client computed with its own private key.
        let client_ek = tsproto_types::crypto::EccKeyPubEd25519::from_bytes(ek)
            .0
            .decompress()
            .ok_or(HandshakeError::BadEphemeralKey)?;
        let (iv, mac) =
            algs::compute_iv_mac(&pending.alpha, &pending.beta, &pending.derived, &client_ek);

        Ok(ConnectedParams::new(self.private_key.to_pub(), iv, mac))
    }
}

/// Reads `alpha` and `omega` out of a `clientinitiv` body.
fn parse_clientinitiv(command: &[u8]) -> Result<([u8; 10], EccKeyPubP256), HandshakeError> {
    let (name, mut args) = CommandParser::new(command);
    if name != b"clientinitiv" {
        return Err(HandshakeError::MissingArgument("clientinitiv"));
    }
    let mut alpha = None;
    let mut omega = None;
    for item in &mut args {
        if let CommandItem::Argument(arg) = item {
            match arg.name() {
                b"alpha" => {
                    let raw = BASE64_STANDARD
                        .decode(arg.value().get())
                        .map_err(|e| HandshakeError::BadBase64("alpha", e))?;
                    let mut a = [0u8; 10];
                    if raw.len() == 10 {
                        a.copy_from_slice(&raw);
                        alpha = Some(a);
                    }
                }
                b"omega" => {
                    let s = arg
                        .value()
                        .get_str()
                        .map_err(|_| HandshakeError::MissingArgument("omega"))?;
                    omega = Some(
                        EccKeyPubP256::from_ts(&s)
                            .map_err(|e| HandshakeError::BadKey("omega", Box::new(e)))?,
                    );
                }
                _ => {}
            }
        }
    }
    Ok((
        alpha.ok_or(HandshakeError::MissingArgument("alpha"))?,
        omega.ok_or(HandshakeError::MissingArgument("omega"))?,
    ))
}

/// Reads `ek` and `proof` out of a `clientek` body.
fn parse_clientek(command: &[u8]) -> Result<([u8; 32], Vec<u8>), HandshakeError> {
    let (name, mut args) = CommandParser::new(command);
    if name != b"clientek" {
        return Err(HandshakeError::MissingArgument("clientek"));
    }
    let mut ek = None;
    let mut proof = None;
    for item in &mut args {
        if let CommandItem::Argument(arg) = item {
            match arg.name() {
                b"ek" => {
                    let raw = BASE64_STANDARD
                        .decode(arg.value().get())
                        .map_err(|e| HandshakeError::BadBase64("ek", e))?;
                    let mut key = [0u8; 32];
                    if raw.len() != 32 {
                        return Err(HandshakeError::MissingArgument("ek"));
                    }
                    key.copy_from_slice(&raw);
                    ek = Some(key);
                }
                b"proof" => {
                    proof = Some(
                        BASE64_STANDARD
                            .decode(arg.value().get())
                            .map_err(|e| HandshakeError::BadBase64("proof", e))?,
                    );
                }
                _ => {}
            }
        }
    }
    Ok((
        ek.ok_or(HandshakeError::MissingArgument("ek"))?,
        proof.ok_or(HandshakeError::MissingArgument("proof"))?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsproto_packets::packets::{InC2SInitBuf, InS2CInitBuf, S2CInitData};

    fn addr() -> SocketAddr {
        "127.0.0.1:9987".parse().expect("addr")
    }

    /// `Init1` echoes `random0` reversed, which is what the client checks.
    #[test]
    fn init1_echoes_random0_reversed() {
        let handshake = Handshake::new(addr());
        let packet = handshake.answer_init0(&[1, 2, 3, 4]);
        // `content()` skips the header; the init parser wants the whole packet.
        let mut bytes = packet.header_bytes().to_vec();
        bytes.extend_from_slice(packet.content());
        let init = InS2CInitBuf::try_new(Direction::S2C, bytes).expect("parses");
        match init.data().data() {
            S2CInitData::Init1 { random0_r, .. } => assert_eq!(*random0_r, &[4, 3, 2, 1]),
            other => panic!("wrong step: {other:?}"),
        }
    }

    /// `Init3` carries the puzzle the server will check in `Init4`.
    #[test]
    fn init3_carries_the_puzzle_it_will_check() {
        let mut handshake = Handshake::new(addr());
        let packet = handshake.answer_init2();
        let mut bytes = packet.header_bytes().to_vec();
        bytes.extend_from_slice(packet.content());
        let init = InS2CInitBuf::try_new(Direction::S2C, bytes).expect("parses");
        let S2CInitData::Init3 { x, n, level, .. } = init.data().data() else {
            panic!("wrong step");
        };
        let puzzle = handshake.puzzle.as_ref().expect("a puzzle was stored");
        assert_eq!(puzzle.x, **x);
        assert_eq!(puzzle.n, **n);
        assert_eq!(puzzle.level, *level);
        // A real puzzle, not a degenerate one.
        assert!(
            puzzle.n[0] & 0x80 != 0,
            "the modulus must have its top bit set"
        );
        // The modulus must be odd. A TeamSpeak 6 client refuses an even one
        // with `Error solving puzzle 16` and never answers `Init4`, which is
        // the 30 s "Packet was not acked" disconnect.
        assert_eq!(
            puzzle.n[63] & 0x01,
            1,
            "the modulus must be odd"
        );
    }

    /// `Init4` without a puzzle is a distinct error, not a wrong step.
    ///
    /// The client retransmits its `Init4` after the session that issued the
    /// puzzle ended, so the new session never sent an `Init3`. The session
    /// answers with a fresh `Init3`; before this, the packet was refused as
    /// "should have sent Init2 first" and the connection ended, which the
    /// client then retried into the same wall.
    #[test]
    fn init4_without_a_puzzle_reports_a_missing_puzzle() {
        let mut handshake = Handshake::new(addr());
        // A real `Init4` packet. `answer_init4` rejects a missing puzzle
        // before it looks at the solution, so the values do not matter.
        let packet = tsproto_packets::packets::OutC2SInit4::new(
            1,
            &[0u8; 64],
            &[0u8; 64],
            10000,
            &[0u8; 100],
            &[0u8; 64],
            &[],
            &[],
            "",
        );
        let mut bytes = packet.header_bytes().to_vec();
        bytes.extend_from_slice(packet.content());
        let buf = InC2SInitBuf::try_new(Direction::C2S, bytes).expect("parses");

        match handshake.answer_init4(buf.data()) {
            Err(HandshakeError::PuzzleMissing) => {}
            Err(other) => panic!("wrong error: {other:?}"),
            Ok(_) => panic!("Init4 was accepted without a puzzle"),
        }
        // The retry stores a fresh puzzle, which is what the session sends.
        let _ = handshake.answer_init2();
        assert!(handshake.puzzle.is_some(), "no puzzle was stored");
    }

    /// The IV is `alpha ‖ beta`, so its length follows `beta`.    /// The IV is `alpha ‖ beta`, so its length follows `beta`.
    #[test]
    fn the_shared_iv_length_follows_beta() {
        let alpha = [1u8; 10];
        let beta = [2u8; BETA_LEN];
        let our = EccKeyPrivEd25519::create();
        let other = EccKeyPrivEd25519::create().to_pub();
        let (iv, mac) =
            algs::compute_iv_mac(&alpha, &beta, &our, &other.0.decompress().expect("point"));
        assert_eq!(iv.len(), 10 + BETA_LEN);
        assert_eq!(mac.len(), 8);
    }

    /// A handshake built with a caller's identity uses that identity.
    ///
    /// This is what makes the server's UID stable: the client remembers the key
    /// that signed `initivexpand2`, so generating a fresh one per connection
    /// makes the server look like a different server on every connect.
    #[test]
    fn a_handshake_can_reuse_an_identity() {
        let identity = EccKeyPrivP256::create();
        let expected = identity.to_pub().get_uid();

        for _ in 0..2 {
            let handshake = Handshake::with_identity(addr(), identity.clone());
            assert_eq!(handshake.public_key().get_uid(), expected);
        }

        // A fresh handshake deliberately differs, which is what the test above
        // is pinning.
        let fresh = Handshake::new(addr());
        assert_ne!(fresh.public_key().get_uid(), expected);
    }
}

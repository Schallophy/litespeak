import Foundation

/// Where an incoming line belongs.
///
/// Chat routing is the one piece of shell logic with a decision in it: a direct
/// message is not a channel message, and the event names the recipient on an
/// outgoing line and the sender on an incoming one. Getting that backwards drops
/// a conversation into the public log, or invents a peer id of zero. It is a pure
/// function so it can be tested without a bridge, a server or a window.
enum ChatRouter {
    enum Destination: Equatable {
        /// The channel transcript.
        case channel
        /// A private conversation, keyed by the other person's client id.
        case direct(clientId: Int)
        /// Nowhere: the event names no peer, so there is nothing to attach it to.
        case dropped
    }

    /// Routes one `text_message` event.
    ///
    /// - Parameters:
    ///   - target: the event's `target` field (`server`, `channel`, `client`).
    ///   - fromId: the sender's client id.
    ///   - toId: the recipient's client id; 0 when the target is not a client.
    ///   - ownId: this client's id, `nil` before the handshake finishes.
    static func destination(
        target: String,
        fromId: Int,
        toId: Int,
        ownId: Int?
    ) -> Destination {
        guard target == "client" else { return .channel }
        guard let ownId else {
            // Without knowing our own id there is no way to tell which end of
            // the pair is the peer. Guessing would file the line under the
            // sender, which for an outgoing message is us.
            return .dropped
        }
        let peer = fromId == ownId ? toId : fromId
        return peer == 0 ? .dropped : .direct(clientId: peer)
    }
}

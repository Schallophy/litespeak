//! The handover: moving a running server to a new binary without dropping
//! the clients that are connected to it.
//!
//! # The problem
//!
//! A server restart ends every session. The client notices, waits for the
//! server to come back, and reconnects — the official client takes about
//! forty seconds to do it, and the users notice every second of that.
//!
//! # The shape of the solution
//!
//! The old process and the new one run side by side for a moment. The old
//! one owns the socket and the sessions; it stops reading the socket, writes
//! its state out, and hands the socket over. The new one picks the socket
//! up and rebuilds the sessions from the state it was given.
//!
//! Three things travel:
//!
//! * the socket, as a file descriptor passed over a unix socket;
//! * the world — the channels, the groups, the clients and their rows;
//! * the sessions — the negotiated keys and the packet numbering of every
//!   connected client.
//!
//! # Why the datagrams survive
//!
//! A file descriptor passed over `SCM_RIGHTS` is *shared*, not moved: both
//! processes hold it, and whichever reads first gets the datagram. So the
//! old process has to stop reading before the new one starts. The datagrams
//! that arrive in between wait in the kernel's receive buffer, and the new
//! process reads them when it takes over.
//!
//! That makes the gap free: a client that keeps talking through the handover
//! loses nothing, because the packets queue up rather than being dropped.
//! Measured on a real socket: a ten-second gap lost no datagram.
//!
//! # Why the database is not read twice
//!
//! The new process does not import the database. It receives the world's
//! state from the old process, which is the state as it was at the moment
//! of the handover — newer than anything the database holds, because the old
//! process writes the database on its way out.
//!
//! Two processes writing the database at the same time would be a mess: the
//! write is a full rewrite of the rows this server owns, so the second one
//! would overwrite the first one's changes. The handover avoids that by
//! having exactly one writer at a time: the old process writes and stops,
//! then the new one starts writing.
//!
//! # The transport
//!
//! A unix *stream* socket, not a datagram one. The state is bigger than a
//! datagram can carry — a datagram socket caps a message at a couple of
//! kilobytes on macOS — and a stream has no such limit. The descriptor
//! travels as the control data of the first message, and the state follows
//! as the message's bytes.

#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// What the old process sends to the new one.
///
/// The socket arrives with this, as a file descriptor on the same unix
/// socket. The payload is the state; the descriptor is the socket.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Handover {
    /// The world: the channels, the groups, the clients and their rows.
    pub world: litespeak_server_core::store::Stored,
    /// The members that are connected right now.
    ///
    /// The stored state holds the accounts; this holds the sessions. Without
    /// it the new process would know who the clients are but not that they
    /// are there, and every command would be refused.
    pub members: Vec<litespeak_server_core::live::LiveClient>,
    /// The sessions, one per connected client.
    pub sessions: Vec<SessionHandover>,
}

/// One connected client, as it travels to the new process.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SessionHandover {
    /// The peer at the other end.
    pub peer: std::net::SocketAddr,
    /// The client's session id.
    pub client_id: u16,
    /// The negotiated keys and the packet numbering.
    pub session: tsproto::handover::SessionState,
}

/// Restore only members whose channels exist, and only transport sessions
/// with a live member behind them. Old senders may omit transient rooms.
pub fn restore_members(
    world: &litespeak_server_core::world::World,
    members: &[litespeak_server_core::live::LiveClient],
    sessions: &mut Vec<SessionHandover>,
) -> usize {
    let live: std::collections::HashSet<_> = world.with_state(|state| {
        members
            .iter()
            .filter(|member| state.restore_member(member))
            .map(|member| member.id)
            .collect()
    });
    sessions.retain(|session| live.contains(&session.client_id));
    live.len()
}

/// Where the new process listens for a handover.
///
/// The path is derived from the state file, so a server and the one that
/// replaces it agree on it without anybody configuring it twice.
pub fn socket_path(state_path: &Path) -> PathBuf {
    let mut path = state_path.to_path_buf();
    path.set_extension("handover");
    path
}

/// The receiving end: a unix socket that a handover arrives on.
#[cfg(unix)]
pub struct Receiver {
    listener: UnixListener,
}

#[cfg(unix)]
impl Receiver {
    /// Starts listening.
    pub fn bind(path: &Path) -> std::io::Result<Receiver> {
        // A leftover socket from a server that died would stop the bind.
        let _ = std::fs::remove_file(path);
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        Ok(Receiver {
            listener: UnixListener::bind(path)?,
        })
    }

    /// Waits for a handover and returns it with the socket it carried.
    ///
    /// The descriptor and the payload arrive together: the descriptor as the
    /// message's control data, the payload as its bytes.
    pub fn receive(&self) -> std::io::Result<(Handover, std::net::UdpSocket)> {
        let (mut stream, _) = self.listener.accept()?;
        let (handover, fd) = read_handover(&mut stream)?;
        let socket = unsafe { std::net::UdpSocket::from_raw_fd(fd) };
        Ok((handover, socket))
    }

    /// Removes the socket file the receiver was listening on.
    ///
    /// A leftover file would make the next handover's connect fail on a
    /// listener nobody is behind, so the process that took over clears it as
    /// soon as the next process may want the path. The listener is kept for
    /// the lifetime of the receiver, so this is called once the state is in.
    pub fn cleanup(&self, path: &Path) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(unix)]
/// Reads a systemd-style environment file: `KEY=VALUE`, one per line.
///
/// `systemd` reads `EnvironmentFile=` when the service starts, and a handover
/// child is spawned by the running process instead, so it inherits the old
/// process's environment. A value that changed in the file since the last
/// real start — the version after a hot update, for one — would never reach
/// the new process. The handover therefore reads the file itself, when the
/// unit names one, and applies it to the child.
///
/// The syntax is the subset `EnvironmentFile=` actually uses: blank lines and
/// `#` comments are skipped, the value is everything after the first `=`, and
/// a single pair of surrounding quotes is removed.
pub fn read_env_file(path: &Path) -> std::io::Result<Vec<(String, String)>> {
    let text = std::fs::read_to_string(path)?;
    let mut values = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let mut value = value.trim();
        if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
        {
            value = &value[1..value.len() - 1];
        }
        values.push((key.to_string(), value.to_string()));
    }
    Ok(values)
}

#[cfg(unix)]
/// The path to run to replace this process.
///
/// On Linux `/proc/self/exe` names the file this process was started from, and
/// it gains a ` (deleted)` suffix once that file has been replaced — which is
/// what a deploy does: the new binary is moved into place and the old inode is
/// unlinked. Running the suffixed path fails with `NotFound`, and the handover
/// then exits without handing anything over. The suffix is stripped and the
/// file that is there now — the new binary, which is the one a reload wants to
/// start anyway — is used.
pub fn replacement_executable(current: &Path) -> std::io::Result<PathBuf> {
    if current.exists() {
        return Ok(current.to_path_buf());
    }
    let Some(name) = current.file_name() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{} has no file name", current.display()),
        ));
    };
    let stripped = name.as_bytes().strip_suffix(b" (deleted)");
    if let Some(stripped) = stripped {
        let path = current.with_file_name(std::ffi::OsStr::from_bytes(stripped));
        if path.exists() {
            return Ok(path);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!("{} does not exist", current.display()),
    ))
}

/// The sending end.
#[cfg(unix)]
pub struct Sender {
    stream: UnixStream,
}

#[cfg(unix)]
impl Sender {
    /// Connects to a receiver that is already listening.
    ///
    /// The receiver is the process that was just started, so the socket may
    /// not exist yet; this waits for it rather than failing.
    pub fn connect(path: &Path) -> std::io::Result<Sender> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match UnixStream::connect(path) {
                Ok(stream) => return Ok(Sender { stream }),
                // The receiver is the process that was just started, so the
                // socket may not exist yet. It may also still be the stale
                // socket from the previous handover, which nobody listens on
                // any more: that answers `ConnectionRefused` until the new
                // process replaces it. Both mean "try again".
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    if std::time::Instant::now() >= deadline {
                        return Err(error);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Sends the state and the socket.
    ///
    /// The descriptor goes first, with a message of a few bytes. The state
    /// follows as ordinary writes. The order matters: a stream socket has a
    /// small send buffer, and a large write would block until the receiver
    /// started reading — but the receiver waits for the descriptor before it
    /// reads anything, so the two would wait for each other. The descriptor
    /// is small enough that its write always fits in the buffer.
    pub fn send(&mut self, handover: &Handover, socket: RawFd) -> std::io::Result<()> {
        let mut text = serde_json::to_vec(handover)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        // The length goes first, so the receiver knows how much to read. It is
        // a fixed eight bytes, so the reader can read it in one go.
        let mut framed = (text.len() as u64).to_le_bytes().to_vec();
        framed.append(&mut text);
        send_with_fd(&mut self.stream, &framed[..8], socket)?;
        self.stream.write_all(&framed[8..])?;
        Ok(())
    }
}

/// Writes a message with a file descriptor attached.
#[cfg(unix)]
fn send_with_fd(stream: &mut UnixStream, payload: &[u8], fd: RawFd) -> std::io::Result<()> {
    use std::mem;

    let mut iov = libc::iovec {
        iov_base: payload.as_ptr() as *mut libc::c_void,
        iov_len: payload.len(),
    };
    let mut control = [0u8; 64];
    unsafe {
        let mut msg: libc::msghdr = mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr() as *mut libc::c_void;
        msg.msg_controllen = libc::CMSG_SPACE(mem::size_of::<RawFd>() as u32) as _;

        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(mem::size_of::<RawFd>() as u32) as _;
        std::ptr::copy_nonoverlapping(
            &fd as *const RawFd as *const u8,
            libc::CMSG_DATA(cmsg),
            mem::size_of::<RawFd>(),
        );

        // The payload here is the length header alone: eight bytes, which
        // always fit in the socket's send buffer. The state follows as
        // ordinary writes, so this cannot block.
        let sent = libc::sendmsg(stream.as_raw_fd(), &msg, 0);
        if sent < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if sent as usize != payload.len() {
            return Err(std::io::Error::other(
                "the handover wrote less than the length header",
            ));
        }
    }
    Ok(())
}

/// Reads a message that carries a file descriptor, and the bytes after it.
///
/// The first read gets the descriptor; the rest is read plainly, because a
/// stream socket has no message boundaries.
#[cfg(unix)]
fn read_handover(stream: &mut UnixStream) -> std::io::Result<(Handover, RawFd)> {
    use std::mem;

    // The descriptor comes with the length header: eight bytes, which is
    // what the sender puts in the message with the control data.
    let mut header = [0u8; 8];
    let mut fd: RawFd = -1;
    let mut control = [0u8; 64];
    let mut filled = 0usize;
    while filled < header.len() {
        let mut iov = libc::iovec {
            iov_base: header[filled..].as_mut_ptr() as *mut libc::c_void,
            iov_len: header.len() - filled,
        };
        unsafe {
            let mut msg: libc::msghdr = mem::zeroed();
            msg.msg_iov = &mut iov;
            msg.msg_iovlen = 1;
            msg.msg_control = control.as_mut_ptr() as *mut libc::c_void;
            msg.msg_controllen = control.len() as _;

            let read = libc::recvmsg(stream.as_raw_fd(), &mut msg, 0);
            if read < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if read == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "the handover ended before the descriptor arrived",
                ));
            }
            if fd < 0 {
                let cmsg = libc::CMSG_FIRSTHDR(&msg);
                if !cmsg.is_null() {
                    std::ptr::copy_nonoverlapping(
                        libc::CMSG_DATA(cmsg),
                        &mut fd as *mut RawFd as *mut u8,
                        mem::size_of::<RawFd>(),
                    );
                }
            }
            filled += read as usize;
        }
    }
    if fd < 0 {
        return Err(std::io::Error::other("the handover carried no socket"));
    }
    let length = u64::from_le_bytes(header) as usize;

    // The state follows as ordinary bytes.
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload)?;

    let text = String::from_utf8(payload)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let handover: Handover = serde_json::from_str(&text)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    Ok((handover, fd))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;
    use std::time::Duration;

    /// A deploy replaces the binary this process runs from, and Linux then
    /// names it `<path> (deleted)`, which cannot be executed. The handover has
    /// to reach the new file instead of failing on the old name.
    #[test]
    fn a_replaced_binary_is_still_runnable() {
        let dir =
            std::env::temp_dir().join(format!("litespeak-handover-exe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create the directory");
        let live = dir.join("litespeak-server");
        std::fs::write(&live, b"new binary").expect("write the binary");

        let deleted = dir.join("litespeak-server (deleted)");
        assert_eq!(
            replacement_executable(&deleted).expect("the replaced binary resolves"),
            live,
            "the ` (deleted)` suffix was not stripped"
        );

        // A path that exists is used as it is.
        assert_eq!(
            replacement_executable(&live).expect("the live binary resolves"),
            live
        );

        // A path that is neither is an error, not a guess.
        assert!(
            replacement_executable(&dir.join("gone")).is_err(),
            "a path that does not exist resolved anyway"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A path that a previous handover left behind must not stop the next one.
    ///
    /// The receiver removes its socket when it is done, so the path is free for
    /// the next process. A process that connects before the receiver has bound
    /// — or while the stale file is still there — sees `NotFound` or a
    /// `ConnectionRefused` from a listener nobody is behind. Both mean "wait",
    /// not "give up".
    #[test]
    fn a_stale_socket_is_not_a_reason_to_give_up() {
        // A unix socket path has a hard length limit, and the platform temp
        // directory is long, so this uses the short one.
        let path = std::path::PathBuf::from(format!(
            "/tmp/ls-hs-{}-{}.sock",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        // A receiver comes and goes, leaving the path behind.
        {
            let _ = Receiver::bind(&path).expect("bind the first receiver");
        }
        assert!(path.exists(), "the first receiver left its socket");

        // The real one arrives a moment later.
        let path_for_receiver = path.clone();
        let receiver = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            let receiver = Receiver::bind(&path_for_receiver).expect("bind the second receiver");
            let received = receiver.receive();
            receiver.cleanup(&path_for_receiver);
            received.expect("receive the handover")
        });

        let udp = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind udp");
        let handover = Handover {
            world: litespeak_server_core::store::Stored::fresh(9987),
            members: Vec::new(),
            sessions: Vec::new(),
        };

        // The sender starts before the receiver is listening, and has to wait
        // instead of failing.
        let mut sender = Sender::connect(&path).expect("the sender must wait for the receiver");
        sender
            .send(&handover, udp.as_raw_fd())
            .expect("send the handover");

        let (received, socket) = receiver.join().expect("the receiver thread");
        assert_eq!(
            socket.local_addr().expect("addr"),
            udp.local_addr().expect("addr"),
            "the sender and the receiver disagree on the socket"
        );
        assert_eq!(received.world.name, handover.world.name);
        assert!(!path.exists(), "the receiver did not clean up its socket");
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(all(test, unix))]
mod env_file_tests {
    use super::read_env_file;

    /// A handover child inherits the parent's environment, so the unit's
    /// environment file is read again and its values reach the child.
    #[test]
    fn the_environment_file_is_read_the_way_systemd_reads_it() {
        let path = std::path::PathBuf::from(format!(
            "/tmp/ls-env-{}-{}.env",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(
            &path,
            "# a comment\n\nLITESPEAK_SERVER_VERSION=0.5.4 [Build: 1]\nLITESPEAK_QUERY_PASSWORD=\"s3cret\"\nEMPTY=\nWITH_EQUALS=a=b\n",
        )
        .expect("write");
        let values = read_env_file(&path).expect("read");
        let _ = std::fs::remove_file(&path);
        assert!(
            values.contains(&(
                "LITESPEAK_SERVER_VERSION".to_string(),
                "0.5.4 [Build: 1]".to_string()
            )),
            "{values:?}"
        );
        assert!(
            values.contains(&("LITESPEAK_QUERY_PASSWORD".to_string(), "s3cret".to_string())),
            "quotes are not a part of the value: {values:?}"
        );
        assert!(
            values.contains(&("EMPTY".to_string(), String::new())),
            "{values:?}"
        );
        assert!(
            values.contains(&("WITH_EQUALS".to_string(), "a=b".to_string())),
            "only the first `=` splits: {values:?}"
        );
    }
}

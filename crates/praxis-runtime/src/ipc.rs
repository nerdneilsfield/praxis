//! Nonblocking, per-execution framing of authenticated interpreter requests.
use crate::Result;
use serde_json::Value;
use std::{
    io::{self, Read},
    os::unix::{
        io::AsRawFd,
        net::{UnixDatagram, UnixStream},
    },
};
pub(crate) const IPC_POLL_BACKOFF_MS: [libc::c_int; 4] = [2, 5, 15, 25];
pub(crate) fn poll_ipc(
    channel: &UnixDatagram,
    pending: &[(UnixStream, Vec<u8>)],
    timeout_ms: libc::c_int,
) {
    let mut fds = Vec::with_capacity(1 + pending.len());
    fds.push(libc::pollfd {
        fd: channel.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    });
    for (stream, _) in pending {
        fds.push(libc::pollfd {
            fd: stream.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
    }
    let _ = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
}

/// Read the requests of the connections that have finished sending. A
/// connection that has not closed its write side yet stays pending, so a
/// silent client never blocks the caller.
pub(crate) fn take_requests(
    pending: &mut Vec<(UnixStream, Vec<u8>)>,
    token: &str,
) -> Result<Vec<(UnixStream, Value)>> {
    let mut ready = Vec::new();
    for (mut stream, mut bytes) in std::mem::take(pending) {
        stream.set_nonblocking(true)?;
        match stream.read_to_end(&mut bytes) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => pending.push((stream, bytes)),
            Ok(_) => {
                let Ok((key, raw)) = serde_json::from_slice::<(String, Value)>(&bytes) else {
                    tracing::warn!(bytes = bytes.len(), "dropping malformed host IPC frame");
                    continue;
                };
                if key != token {
                    tracing::warn!("dropping host IPC frame with mismatched call token");
                    continue;
                }
                stream.set_nonblocking(false)?;
                ready.push((stream, raw));
            }
            Err(error) => {
                tracing::warn!(error = %error, "host IPC stream read failed");
            }
        }
    }
    Ok(ready)
}

//! `praxis daemon proxy`: bridge stdio and the local `daemon.sock`.

use crate::{Result, daemon, rpc::client};
use std::path::Path;
use tokio::{
    io::{self, AsyncWriteExt},
    net::UnixStream,
};

/// Ensure a local daemon is running, connect to its socket, and forward bytes
/// between stdin/stdout and the socket until either side closes.
pub fn run(state: &Path, config: Option<&Path>) -> Result<()> {
    let sock_path = daemon::socket_path(state);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result: Result<()> = runtime.block_on(async move {
        if let Err(err) = client::ensure_local(state, config).await {
            tracing::warn!(
                socket = %sock_path.display(),
                error = %err,
                "rpc proxy failed to ensure local daemon"
            );
            return Err(err.into());
        }
        let stream = match UnixStream::connect(&sock_path).await {
            Ok(stream) => stream,
            Err(err) => {
                tracing::warn!(
                    socket = %sock_path.display(),
                    error = %err,
                    "rpc proxy connect failed"
                );
                return Err(err.into());
            }
        };
        tracing::debug!(socket = %sock_path.display(), "rpc proxy connected");
        let (mut sock_r, mut sock_w) = stream.into_split();
        let mut stdin = io::stdin();
        let mut stdout = io::stdout();

        let mut to_sock = tokio::spawn(async move {
            let res = io::copy(&mut stdin, &mut sock_w).await;
            let _ = sock_w.shutdown().await;
            res
        });

        let mut to_stdout = tokio::spawn(async move {
            let res = io::copy(&mut sock_r, &mut stdout).await;
            let _ = stdout.flush().await;
            res
        });

        tokio::select! {
            res = &mut to_sock => {
                match res.map_err(std::io::Error::other) {
                    Ok(Ok(bytes)) => {
                        tracing::debug!(bytes, "rpc proxy stdin EOF");
                        if let Err(err) = to_stdout.await.map_err(std::io::Error::other).and_then(|r| r) {
                            tracing::warn!(error = %err, "rpc proxy socket-to-stdout transport error");
                            return Err(err.into());
                        }
                        tracing::debug!("rpc proxy disconnected");
                    }
                    Ok(Err(err)) | Err(err) => {
                        tracing::warn!(error = %err, "rpc proxy stdin-to-socket transport error");
                        to_stdout.abort();
                        return Err(err.into());
                    }
                }
            }
            res = &mut to_stdout => {
                to_sock.abort();
                match res.map_err(std::io::Error::other) {
                    Ok(Ok(bytes)) => {
                        tracing::debug!(bytes, "rpc proxy daemon socket EOF");
                    }
                    Ok(Err(err)) | Err(err) => {
                        tracing::warn!(error = %err, "rpc proxy socket-to-stdout transport error");
                        return Err(err.into());
                    }
                }
            }
        }
        Ok(())
    });
    runtime.shutdown_background();
    result
}

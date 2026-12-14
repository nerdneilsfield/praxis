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
        client::ensure_local(state, config).await?;
        let stream = UnixStream::connect(&sock_path).await?;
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
                to_stdout.abort();
                res.map_err(std::io::Error::other)??;
            }
            res = &mut to_stdout => {
                to_sock.abort();
                res.map_err(std::io::Error::other)??;
            }
        }
        Ok(())
    });
    runtime.shutdown_background();
    result
}

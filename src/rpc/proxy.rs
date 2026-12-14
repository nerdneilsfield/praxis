//! `praxis daemon proxy`: bridge stdio and the local `daemon.sock`.

use crate::{Result, daemon};
use std::path::Path;
use tokio::{
    io::{self, AsyncWriteExt},
    net::UnixStream,
};

/// Ensure a local daemon is running, connect to its socket, and forward bytes
/// between stdin/stdout and the socket until either side closes.
pub fn run(state: &Path, config: Option<&Path>) -> Result<()> {
    // Ensure the daemon is alive and drop the probe connection before opening
    // our async stream.
    let conn = daemon::for_work(state, true, config)?.ok_or("no daemon")?;
    drop(conn);

    let sock_path = daemon::socket_path(state);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let stream = UnixStream::connect(&sock_path).await?;
        let (mut sock_r, mut sock_w) = stream.into_split();
        let mut stdin = io::stdin();
        let mut stdout = io::stdout();

        let to_sock = tokio::spawn(async move {
            let res = io::copy(&mut stdin, &mut sock_w).await;
            let _ = sock_w.shutdown().await;
            res
        });

        let to_stdout = io::copy(&mut sock_r, &mut stdout).await;
        let _ = stdout.flush().await;
        to_sock.abort();
        to_stdout?;
        Ok(())
    })
}

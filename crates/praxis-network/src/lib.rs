//! Private TCP endpoints for the Relay server and the local connector.
mod wireguard;

use clap::{Args, Subcommand};
use std::{
    fs,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};
use tailscale::{AuthState, Device};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
};
use ts_netstack_smoltcp::{CreateSocket, netcore::Channel, netsock};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Args, Clone)]
pub struct Tailnet {
    /// Name of this independent Praxis device
    #[arg(long, env = "TS_HOSTNAME")]
    hostname: Option<String>,
    /// Tailscale-compatible control server
    #[arg(long, env = "TS_CONTROL_URL")]
    control_url: Option<String>,
}

#[derive(Subcommand)]
pub enum Tailscale {
    /// Register this device via a browser link or TS_AUTH_KEY
    Login(Tailnet),
    /// Show the registered node and its private IP
    Status(Tailnet),
    /// Forget this local identity (remove the device separately in the admin console)
    Logout,
    /// Make a remote tailnet TCP service available on this machine
    Connect {
        #[command(flatten)]
        node: Tailnet,
        /// Remote IP or MagicDNS name with port
        target: String,
        #[arg(long, default_value = "127.0.0.1:43879")]
        bind: SocketAddr,
    },
    /// Listen on this device's tailnet IP and forward to a local TCP service
    Serve {
        #[command(flatten)]
        node: Tailnet,
        target: SocketAddr,
        #[arg(long)]
        port: u16,
    },
}

#[derive(Args)]
pub struct Wireguard {
    /// WireGuard .conf profile
    #[arg(long, env = "PRAXIS_WIREGUARD_CONFIG")]
    profile: PathBuf,
    /// Remote private TCP service, or local destination with --serve
    target: SocketAddr,
    /// Local listening address for outbound connections
    #[arg(long, conflicts_with = "serve", default_value = "127.0.0.1:43879")]
    bind: SocketAddr,
    /// Listen on the WireGuard interface at this port
    #[arg(long)]
    serve: Option<u16>,
}

#[derive(Clone)]
pub enum Network {
    Tailnet(Device, IpAddr),
    Wireguard(Channel, IpAddr),
}

pub fn identity(state: &Path, site: &str) -> PathBuf {
    state.join("tailscale").join(format!("{site}.json"))
}

impl Tailnet {
    pub fn from_env() -> Self {
        Self {
            hostname: std::env::var("TS_HOSTNAME").ok(),
            control_url: std::env::var("TS_CONTROL_URL").ok(),
        }
    }

    pub async fn join(&self, keys: &Path, login: bool) -> Result<Network> {
        if !login && !keys.try_exists()? && std::env::var_os("TS_AUTH_KEY").is_none() {
            return Err("Tailscale login required: run tailscale login for this profile".into());
        }
        fs::create_dir_all(keys.parent().unwrap())?;
        let mut config = tailscale::Config::default_with_key_file(keys).await?;
        config.requested_hostname.clone_from(&self.hostname);
        if let Some(url) = &self.control_url {
            config.control_server_url = url.parse()?;
        }
        config.client_name = Some("praxis".into());
        init_tls();
        let device = Device::new(&config, tailscale::config::auth_key_from_env()).await?;
        if let AuthState::NotAuthorized(url) = device.is_authorized().await? {
            if !login {
                return Err("Tailscale authorization required: run tailscale login".into());
            }
            eprintln!("Authorize this Praxis device in your browser:\n{url}");
        }
        let node = device.self_node().await?;
        let ip = node.tailnet_address.ipv4.addr();
        eprintln!("Tailscale {} · {ip}", node.fqdn(false));
        Ok(Network::Tailnet(device, ip.into()))
    }
}

impl Network {
    pub async fn listen(&self, port: u16) -> Result<netsock::TcpListener> {
        let listener = match self {
            Self::Tailnet(dev, ip) => dev.tcp_listen((*ip, port).into()).await?,
            Self::Wireguard(ch, ip) => ch.tcp_listen((*ip, port).into()).await?,
        };
        eprintln!("Private TCP listener {}", listener.local_addr());
        Ok(listener)
    }

    pub async fn resolve(&self, name: &str, port: u16) -> Result<SocketAddr> {
        if let Ok(ip) = name.parse::<IpAddr>() {
            return Ok((ip, port).into());
        }
        let Self::Tailnet(device, _) = self else {
            return Err("use a WireGuard IP address".into());
        };
        let peer = device
            .peer_by_name(name)
            .await?
            .ok_or("unknown tailnet peer")?;
        Ok((peer.tailnet_address.ipv4.addr(), port).into())
    }

    pub async fn dial(&self, addr: SocketAddr) -> Result<netsock::TcpStream> {
        Ok(match self {
            Self::Tailnet(device, _) => device.tcp_connect(addr).await?,
            Self::Wireguard(channel, ip) => {
                channel
                    .tcp_connect((*ip, rand::random_range(49152..=65535)).into(), addr)
                    .await?
            }
        })
    }

    async fn forward(&self, bind: SocketAddr, target: SocketAddr) -> Result<()> {
        let local = TcpListener::bind(bind).await?;
        eprintln!("{} -> {target}", local.local_addr()?);
        loop {
            let (mut stream, _) = local.accept().await?;
            let network = self.clone();
            tokio::spawn(async move {
                let mut peer = match network.dial(target).await {
                    Ok(peer) => peer,
                    Err(error) => {
                        eprintln!("{target}: {error}");
                        return;
                    }
                };
                let _ = copy_bidirectional(&mut stream, &mut peer).await;
            });
        }
    }

    async fn serve(&self, port: u16, target: SocketAddr) -> Result<()> {
        let listener = self.listen(port).await?;
        loop {
            let mut peer = listener.accept().await?;
            tokio::spawn(async move {
                match TcpStream::connect(target).await {
                    Ok(mut stream) => {
                        let _ = copy_bidirectional(&mut peer, &mut stream).await;
                    }
                    Err(error) => eprintln!("{target}: {error}"),
                }
            });
        }
    }
}

pub async fn tailscale(command: Tailscale, keys: PathBuf) -> Result<()> {
    use Tailscale::*;
    let node = match &command {
        Logout => {
            if keys.try_exists()? {
                fs::remove_file(keys)?;
            }
            println!("Local Tailscale identity removed. Revoke the node in the admin console.");
            return Ok(());
        }
        Login(node) | Status(node) | Connect { node, .. } | Serve { node, .. } => node,
    };
    let network = node.join(&keys, matches!(command, Login(_))).await?;
    let Network::Tailnet(device, _) = &network else {
        unreachable!()
    };
    match command {
        Login(_) | Status(_) => {
            device.force_shutdown(Some(Duration::from_secs(3))).await;
            Ok(())
        }
        Connect { target, bind, .. } => {
            let addr = match target.parse::<SocketAddr>() {
                Ok(addr) => addr,
                Err(_) => {
                    let (name, port) = target.rsplit_once(':').ok_or("expected host:port")?;
                    network.resolve(name, port.parse()?).await?
                }
            };
            network.forward(bind, addr).await
        }
        Serve { port, target, .. } => network.serve(port, target).await,
        Logout => unreachable!(),
    }
}

pub async fn wireguard(args: Wireguard) -> Result<()> {
    let network = Network::wireguard(&args.profile).await?;
    match args.serve {
        Some(port) => network.serve(port, args.target).await,
        None => network.forward(args.bind, args.target).await,
    }
}

pub use tailscale::axum::Listener;

/// Private path to the host-facing Relay listener.
#[derive(Args, Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Link {
    /// Use this profile's built-in Tailscale device
    #[arg(long, conflicts_with = "wireguard")]
    pub tailscale: bool,
    /// WireGuard .conf for the built-in userspace interface
    #[arg(long, value_name = "FILE", env = "PRAXIS_RELAY_WIREGUARD")]
    pub wireguard: Option<PathBuf>,
}

impl Link {
    pub async fn open(&self, keys: &Path) -> Result<Option<Network>> {
        if let Some(path) = &self.wireguard {
            return Network::wireguard(path).await.map(Some);
        }
        if self.tailscale {
            let node = Tailnet::from_env();
            return node.join(keys, false).await.map(Some);
        }
        Ok(None)
    }
}

pub fn init_tls() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

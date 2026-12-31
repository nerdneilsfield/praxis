//! The relay connector is a supervised bridge. Only this process has access
//! to both the local RPC socket and the endpoint's private Noise key.
mod channel;
use praxis_network as network;
pub(crate) mod management;
const INVITE_TTL: Duration = Duration::from_secs(180);
#[cfg(feature = "web")]
mod web;

use crate::{
    Result,
    config::{self, Bridge, Daemon},
};
use aws_lc_rs::signature::{KeyPair, ML_DSA_65_SIGNING, PqdsaKeyPair};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;
use url::Url;

#[derive(clap::Args)]
pub struct Args {
    /// Local registration name. Omit for the original default relay.
    #[arg(long, global = true, env = "PRAXIS_RELAY_SITE", value_parser = site_name, default_value = "default")]
    site: String,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Sign in or connect directly over a private Tailscale network
    #[command(subcommand)]
    Tailscale(network::Tailscale),
    /// Connect through a WireGuard profile without a system VPN client
    Wireguard(network::Wireguard),
    /// Register this host. Takes effect on the next daemon start.
    Enable {
        /// HTTP or HTTPS URL for registration, control and uploads (optional port)
        #[arg(long, env = "PRAXIS_RELAY_URL", hide_env_values = true, value_parser = endpoint)]
        relay_url: String,
        /// Browser relay address for invitations. Defaults to --relay-url.
        #[arg(long, env = "PRAXIS_RELAY_PUBLIC_URL", hide_env_values = true, value_parser = endpoint)]
        public_url: Option<String>,
        /// Explicit browser download address. Defaults to --public-url when set.
        #[arg(long, env = "PRAXIS_RELAY_PUBLIC_DOWN_URL", hide_env_values = true, value_parser = endpoint)]
        public_down_url: Option<String>,
        /// Optional connector download address. Shared by browsers unless --public-url is set.
        #[arg(long, env = "PRAXIS_RELAY_DOWN_URL", hide_env_values = true, value_parser = endpoint)]
        down_url: Option<String>,
        #[command(flatten)]
        link: network::Link,
        /// Cloudflare Access service-token JSON for the primary HTTPS origin
        #[arg(long, env = "PRAXIS_RELAY_CF_ACCESS_FILE")]
        cf_access_file: Option<PathBuf>,
        /// Connector-only HTTP(S) or SOCKS5(H) proxy URL, or direct
        #[arg(long, env = "PRAXIS_RELAY_PROXY", hide_env_values = true)]
        proxy: Option<String>,
        /// Override [relay].app_url for this registration (HTTPS or loopback HTTP)
        #[arg(long, env = "PRAXIS_RELAY_APP_URL", hide_env_values = true, value_parser = app_origin)]
        app_url: Option<String>,
        #[arg(long, env = "PRAXIS_RELAY_NAME", default_value = "Praxis")]
        name: String,
    },
    /// Run the connector in the foreground (normally managed by the daemon)
    Connect,
    /// Issue a single-use invitation and confirm the browser fingerprint
    Pair {
        /// Use this trusted Web origin for this invitation only
        #[arg(long, env = "PRAXIS_RELAY_APP_URL", hide_env_values = true, value_parser = app_origin)]
        app_url: Option<String>,
    },
    /// Show local registration and connectivity
    Status,
    /// List paired owner devices
    Devices,
    /// Disconnect and forget this device fingerprint across all relay sites
    Revoke { device: String },
    /// Stop remote access and forget this registration and its devices
    Disable,
}

fn endpoint(raw: &str) -> std::result::Result<String, String> {
    let url = Url::parse(raw).map_err(|e| e.to_string())?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("expected an HTTP or HTTPS URL without credentials, query or fragment".into());
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn app_origin(raw: &str) -> std::result::Result<String, String> {
    let origin = endpoint(raw)?;
    let url = Url::parse(&origin).map_err(|e| e.to_string())?;
    let local = match url.host() {
        Some(url::Host::Domain("localhost")) => true,
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if url.path() != "/" || url.scheme() == "http" && !local {
        return Err("expected an HTTPS app origin (HTTP only on loopback)".into());
    }
    Ok(origin)
}

#[derive(Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    link: network::Link,
    #[serde(skip_serializing_if = "Option::is_none")]
    cf_access_file: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    proxy: Option<String>,
    relay: String,
    down: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    public_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    public_down_url: Option<String>,
    app: Option<String>,
    name: String,
    route: String,
    secret: String,
    private: String,
    signing_seed: String,
    public: String,
}

impl Settings {
    fn browser_endpoints(&self) -> (&str, &str) {
        let relay = self.public_url.as_deref().unwrap_or(&self.relay);
        // A private download address must never leak into a public invitation.
        let down = self
            .public_down_url
            .as_ref()
            .or(self.public_url.as_ref())
            .unwrap_or(&self.down);
        (relay, down)
    }

    fn offer(&self, token: &str) -> Value {
        let (relay, down) = self.browser_endpoints();
        let mut offer = json!({
            "v": 2, "relay": relay, "route": self.route, "key": self.public,
            "invite": token, "name": self.name,
        });
        if down != relay {
            offer["down"] = json!(down);
        }
        offer
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Device {
    key: String,
    #[serde(skip)]
    revoked: CancellationToken,
}

type Devices = BTreeMap<String, Device>;

fn site_name(raw: &str) -> std::result::Result<String, String> {
    if raw.is_empty()
        || raw.starts_with('-')
        || raw.len() > 32
        || !raw
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    {
        return Err("use 1–32 lowercase ASCII letters, digits, hyphens or underscores, without a leading hyphen".into());
    }
    Ok(raw.into())
}

fn site_dir(state: &Path, site: &str) -> PathBuf {
    let root = state.join("relay");
    if site == "default" {
        root
    } else {
        root.join("sites").join(site)
    }
}

fn control_socket(dir: &Path) -> PathBuf {
    dir.join("ctl")
}

fn check_socket(path: &Path) -> Result<()> {
    std::os::unix::net::SocketAddr::from_pathname(path)
        .map_err(|e| format!("invalid relay control socket {}: {e}", path.display()))?;
    Ok(())
}

#[derive(Default)]
struct Registrations {
    sites: BTreeMap<String, PathBuf>,
    errors: Vec<String>,
}

impl Registrations {
    fn inspect(&mut self, site: &str, dir: PathBuf) {
        match dir.join("config.json").try_exists() {
            Ok(true) => {
                self.sites.insert(site.to_owned(), dir);
            }
            Ok(false) => (),
            Err(e) => self.errors.push(format!("{site}: {e}")),
        }
    }
}

fn registrations(state: &Path) -> Registrations {
    let mut found = Registrations::default();
    let root = site_dir(state, "default");
    let named = root.join("sites");
    found.inspect("default", root);
    let entries = match fs::read_dir(&named) {
        Ok(entries) => entries,
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                found.errors.push(format!("{}: {e}", named.display()));
            }
            return found;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                found.errors.push(format!("{}: {e}", named.display()));
                continue;
            }
        };
        let site = entry.file_name().to_string_lossy().into_owned();
        match entry.file_type() {
            Err(e) => found.errors.push(format!("{site}: {e}")),
            Ok(kind) if !kind.is_dir() => (),
            Ok(_) if site == "default" || site_name(&site).is_err() => {
                found.errors.push(format!("invalid relay site: {site}"));
            }
            Ok(_) => found.inspect(&site, entry.path()),
        }
    }
    found
}

pub(crate) fn configure(state: &Path, daemon: &mut Daemon) -> Result<BTreeMap<String, PathBuf>> {
    let mut configs = BTreeMap::new();
    let found = registrations(state);
    for error in found.errors {
        tracing::warn!(%error, "skipping unreadable relay registration");
    }
    for (site, dir) in found.sites {
        if let Err(error) = check_socket(&control_socket(&dir)) {
            tracing::warn!(%site, %error, "skipping unusable relay registration");
            continue;
        }
        let mut name = String::from("praxis-relay");
        // Pin every managed site, including default, even if the daemon inherited PRAXIS_RELAY_SITE.
        let mut args = vec![
            "--state-dir".into(),
            state.to_string_lossy().into_owned(),
            "relay".into(),
            "--site".into(),
            site.clone(),
            "connect".into(),
        ];
        if let Some(config) = &daemon.config {
            args.extend(["--config".into(), config.to_string_lossy().into_owned()]);
        }
        if site != "default" {
            name.push_str(&format!("-{site}"));
        }
        if daemon.bridge.iter().any(|b| b.name == name) {
            return Err(format!("the managed relay reserves bridge {name}").into());
        }
        configs.insert(name.clone(), dir.join("config.json"));
        daemon.bridge.push(Bridge {
            name,
            command: std::env::current_exe()?.to_string_lossy().into_owned(),
            args,
            env: BTreeMap::from([("PRAXIS_REMOTE".into(), String::new())]),
            login_shell: Some(false),
        });
    }
    Ok(configs)
}

struct ConnectorLock(fs::File);

impl Drop for ConnectorLock {
    fn drop(&mut self) {
        // A concurrent fork may still hold a duplicate descriptor until exec.
        let _ = self.0.unlock();
    }
}

fn lock(dir: &Path) -> Result<ConnectorLock> {
    let file = fs::File::create(dir.join("lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(ConnectorLock(file)),
        Err(fs::TryLockError::WouldBlock) => Err("connector is already running".into()),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}
fn load_devices(dir: &Path) -> Result<Devices> {
    let file = dir.join("owners.json");
    if !file.try_exists()? {
        return Ok(Devices::new());
    }
    Ok(serde_json::from_slice(&fs::read(file)?)?)
}
fn store_devices(dir: &Path, devices: &Devices) -> Result<()> {
    config::write_atomic(&dir.join("owners.json"), &serde_json::to_vec(devices)?)
}
fn remove_config(dir: &Path) -> Result<()> {
    fs::remove_file(dir.join("config.json"))?;
    store_devices(dir, &Devices::new())
}
// reqwest keeps HTTP/TLS, pooling and timeouts. Only the underlying TCP dial
// changes. The private Unix socket is scoped to this connector process.
async fn http(
    proxy: Option<&str>,
    network: Option<&network::Network>,
    base: &str,
    access_file: Option<&Path>,
) -> Result<reqwest::Client> {
    let mut client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .http2_adaptive_window(true)
        .connect_timeout(Duration::from_secs(12))
        .read_timeout(Duration::from_secs(70));
    if let Some(file) = access_file {
        #[derive(Deserialize)]
        struct AccessToken {
            client_id: String,
            client_secret: String,
        }
        if !base.starts_with("https://") {
            return Err("Cloudflare Access requires HTTPS".into());
        }
        let token: AccessToken = serde_json::from_slice(&fs::read(file)?)?;
        let mut headers = reqwest::header::HeaderMap::new();
        for (key, value) in [
            ("cf-access-client-id", token.client_id),
            ("cf-access-client-secret", token.client_secret),
        ] {
            let mut header = reqwest::header::HeaderValue::from_str(&value)?;
            header.set_sensitive(true);
            headers.insert(key, header);
        }
        client = client.default_headers(headers);
    }
    if let Some(net) = network {
        if proxy.is_some_and(|p| p != "direct") {
            return Err("choose a private network or a proxy for this site".into());
        }
        let url = Url::parse(base)?;
        let remote = net
            .resolve(
                url.host_str()
                    .ok_or("missing relay host")?
                    .trim_matches(['[', ']']),
                url.port_or_known_default().ok_or("missing port")?,
            )
            .await?;
        let dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let path = dir.path().join("relay");
        let listener = UnixListener::bind(&path)?;
        let network = net.clone();
        tokio::spawn(async move {
            let _dir = dir;
            while let Ok((mut stream, _)) = listener.accept().await {
                let network = network.clone();
                tokio::spawn(async move {
                    let Ok(Ok(mut peer)) =
                        timeout(Duration::from_secs(12), network.dial(remote)).await
                    else {
                        return;
                    };
                    let _ = tokio::io::copy_bidirectional(&mut stream, &mut peer).await;
                });
            }
        });
        return Ok(client.no_proxy().unix_socket(path).build()?);
    }
    match proxy {
        None => (),
        Some("direct") => client = client.no_proxy(),
        Some(raw) => {
            let url = Url::parse(raw)?;
            if !matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
                || url.host().is_none()
                || !matches!(url.path(), "" | "/")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(
                    "expected direct or an HTTP(S)/SOCKS5(H) proxy without credentials or path"
                        .into(),
                );
            }
            client = client.proxy(reqwest::Proxy::all(url)?);
        }
    }
    Ok(client.build()?)
}

pub async fn run(args: Args, state: &Path, config: Option<&Path>) -> Result<()> {
    let Args { site, action } = args;
    match action {
        Action::Tailscale(command) => {
            return network::tailscale(command, network::identity(state, &site)).await;
        }
        Action::Wireguard(command) => return network::wireguard(command).await,
        _ => {}
    }
    if let Action::Revoke { device } = action {
        revoke_all(state, &device).await?;
        println!("Device revoked across all relay sites");
        return Ok(());
    }
    let dir = site_dir(state, &site);
    let path = dir.join("config.json");
    let socket = control_socket(&dir);
    if let Action::Enable {
        relay_url,
        mut link,
        cf_access_file,
        proxy,
        public_url,
        public_down_url,
        down_url,
        app_url,
        name,
    } = action
    {
        check_socket(&socket)?;
        if name.trim().is_empty() || name.len() > 96 || name.chars().any(char::is_control) {
            return Err("provide a nonempty host name of at most 96 bytes".into());
        }
        fs::create_dir_all(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        let _lock = lock(&dir)?;
        if path.exists() {
            return Err("already registered; use relay status".into());
        }
        #[derive(Deserialize)]
        struct Registration {
            route: String,
            secret: String,
        }
        if relay_url.starts_with("http://") {
            eprintln!(
                "Warning: HTTP exposes the registration token, route secret and connection tickets to the network. Use HTTPS on untrusted networks."
            );
        } else if [&down_url, &public_url, &public_down_url]
            .into_iter()
            .flatten()
            .any(|url| url.starts_with("http://"))
        {
            eprintln!("Warning: HTTP relay endpoints expose connection tickets to the network.");
        }
        let configured = Daemon::load(config)?.relay.proxy;
        if let Some(path) = &mut link.wireguard {
            *path = path.canonicalize()?;
        }
        let cf_access_file = cf_access_file.map(fs::canonicalize).transpose()?;
        let private = link.open(&network::identity(state, &site)).await?;
        let client = http(
            proxy.as_ref().or(configured.get(&site)).map(String::as_str),
            private.as_ref(),
            &relay_url,
            cf_access_file.as_deref(),
        )
        .await?;
        let mut request = client.post(format!("{relay_url}/v1/register"));
        if let Ok(token) = std::env::var("PRAXIS_RELAY_REGISTRATION_TOKEN") {
            request = request.bearer_auth(token);
        }
        let r = request
            .send()
            .await?
            .error_for_status()?
            .json::<Registration>()
            .await?;
        let keys = channel::builder()?.generate_keypair()?;
        let signing = PqdsaKeyPair::generate(&ML_DSA_65_SIGNING)?;
        // Pin the signing key by digest so the invitation fits in a QR code.
        let mut public = keys.public;
        public.extend_from_slice(&Sha256::digest(signing.public_key().as_ref()));
        let settings = Settings {
            link,
            cf_access_file,
            proxy,
            public_url,
            public_down_url,
            down: down_url.unwrap_or_else(|| relay_url.clone()),
            relay: relay_url,
            app: app_url,
            name,
            route: r.route,
            secret: r.secret,
            private: B64.encode(keys.private),
            signing_seed: B64.encode(signing.seed()?.as_ref()),
            public: B64.encode(public),
        };
        store_devices(&dir, &Devices::new())?;
        config::write_atomic(&path, &serde_json::to_vec(&settings)?)?;
        println!(
            "Relay registered. Start the daemon, or restart it when idle, then run praxis relay pair --site {site}. Confirming a new device grants full Owner access, including daemon control."
        );
        return Ok(());
    }
    if !path.try_exists()? {
        if matches!(action, Action::Status | Action::Disable) {
            println!("Relay disabled");
            return Ok(());
        }
        return Err("relay is disabled; run praxis relay enable --help".into());
    }
    match action {
        Action::Enable { .. } => unreachable!(),
        Action::Connect => {
            let _lock = lock(&dir)?;
            let settings: Settings = serde_json::from_slice(&fs::read(&path)?)?;
            if socket.exists() {
                fs::remove_file(&socket)?;
            }
            let listener = UnixListener::bind(&socket)?;
            let configured = Daemon::load(config)?.relay.proxy;
            let proxy = settings
                .proxy
                .as_ref()
                .or(configured.get(&site))
                .map(String::as_str);
            let private = settings.link.open(&network::identity(state, &site)).await?;
            let primary = http(
                proxy,
                private.as_ref(),
                &settings.relay,
                settings.cf_access_file.as_deref(),
            )
            .await?;
            let down_http =
                if Url::parse(&settings.down)?.origin() == Url::parse(&settings.relay)?.origin() {
                    primary.clone()
                } else {
                    http(proxy, private.as_ref(), &settings.down, None).await?
                };
            let host = Arc::new(Host {
                instance: uuid::Uuid::new_v4().simple().to_string(),
                http: primary,
                down_http,
                signing: PqdsaKeyPair::from_seed(
                    &ML_DSA_65_SIGNING,
                    &B64.decode(&settings.signing_seed)?,
                )?,
                settings,
                dir: dir.clone(),
                state: state.to_owned(),
                #[cfg(feature = "web")]
                web_config: config.map(Path::to_owned),
                access: Mutex::new(Access {
                    online: false,
                    connect_ms: 0,
                    reconnects: 0,
                    failure: Some("connecting".to_owned()),
                    invite: None,
                    devices: load_devices(&dir)?,
                }),
            });
            tokio::select! {
                res=channel::control(host.clone())=>res,
                res=host.manage(listener)=>res,
            }
        }
        Action::Devices => {
            let devices = load_devices(&dir)?;
            if devices.is_empty() {
                println!("No paired devices");
            }
            for id in devices.keys() {
                println!("{id}  owner");
            }
            Ok(())
        }
        action => {
            let connection = match UnixStream::connect(&socket).await {
                Ok(s) => s,
                Err(_) => {
                    if matches!(action, Action::Status) {
                        let settings: Settings = serde_json::from_slice(&fs::read(&path)?)?;
                        println!(
                            "Registered · connector offline · {}",
                            settings.browser_endpoints().0
                        );
                        return Ok(());
                    }
                    let _lock = lock(&dir)?;
                    return match action {
                        Action::Disable => remove_config(&dir),
                        _ => Err("connector offline; start the daemon with relay enabled".into()),
                    };
                }
            };
            let mut stream = BufReader::new(connection);
            let cmd = match action {
                Action::Pair { app_url } => {
                    let default_app = Daemon::load(config)?.relay.app_url;
                    json!({"pair": true, "app":app_url, "default_app":default_app})
                }
                Action::Disable => json!("disable"),
                Action::Status => json!("status"),
                _ => unreachable!(),
            };
            stream
                .get_mut()
                .write_all(format!("{cmd}\n").as_bytes())
                .await?;
            let mut lines = stream.lines();
            while let Some(line) = lines.next_line().await? {
                if let Some(error) = line.strip_prefix("error ") {
                    return Err(error.to_owned().into());
                }
                if let Some(id) = line.strip_prefix("confirm ") {
                    eprint!("Grant full owner access to browser fingerprint {id} [y/N] ");
                    io::stderr().flush()?;
                    let mut answer = String::new();
                    io::stdin().read_line(&mut answer)?;
                    let reply = if answer.trim().eq_ignore_ascii_case("y") {
                        b"y\n"
                    } else {
                        b"n\n"
                    };
                    lines.get_mut().get_mut().write_all(reply).await?;
                } else if line.contains("#offer=") {
                    #[cfg(feature = "web")]
                    if io::IsTerminal::is_terminal(&io::stdout())
                        && let Some(qr) = crate::web_ui::auth::render_qr_terminal(&line)
                    {
                        println!("{qr}");
                    }
                    println!("{line}");
                    io::stdout().flush()?;
                } else {
                    println!("{line}");
                    return Ok(());
                }
            }
            Err("pairing expired or connector closed".into())
        }
    }
}

// A verified key identifies the same Principal on every route. Each connector
// owns its live cancellation tokens and is the only writer while running.
async fn revoke_all(state: &Path, id: &str) -> Result<()> {
    let mut removed = false;
    let Registrations { sites, mut errors } = registrations(state);
    let requests = sites.into_iter().map(|(site, dir)| async move {
        let result = timeout(Duration::from_secs(5), revoke_site(&dir, id))
            .await
            .map(|r| r.map_err(|e| e.to_string()));
        (site, result)
    });
    for (site, result) in futures_util::future::join_all(requests).await {
        match result {
            Ok(Ok(found)) => removed |= found,
            Ok(Err(e)) => errors.push(format!("{site}: {e}")),
            Err(_) => errors.push(format!("{site}: connector timed out")),
        }
    }
    if !errors.is_empty() {
        return Err(format!("revocation incomplete: {}", errors.join(", ")).into());
    }
    if !removed {
        return Err("unknown device".into());
    }
    Ok(())
}

async fn revoke_site(dir: &Path, id: &str) -> Result<bool> {
    let Ok(mut stream) = UnixStream::connect(control_socket(dir)).await else {
        let _lock = lock(dir)?;
        return revoke(dir, &mut load_devices(dir)?, id);
    };
    let cmd = json!({"revoke":id});
    stream.write_all(format!("{cmd}\n").as_bytes()).await?;
    let mut response = String::new();
    BufReader::new(stream).read_line(&mut response).await?;
    match response.trim_end() {
        "Device revoked" => Ok(true),
        "error unknown device" => Ok(false),
        "" => Err("connector closed".into()),
        error => Err(error.to_owned().into()),
    }
}

fn revoke(dir: &Path, devices: &mut Devices, id: &str) -> Result<bool> {
    let mut changed = devices.clone();
    let Some(device) = changed.remove(id) else {
        return Ok(false);
    };
    store_devices(dir, &changed)?;
    *devices = changed;
    device.revoked.cancel();
    tracing::info!(target: "praxis::audit", device = id, "owner revoked");
    Ok(true)
}

struct Host {
    instance: String,
    dir: PathBuf,
    state: PathBuf,
    #[cfg(feature = "web")]
    web_config: Option<PathBuf>,
    settings: Settings,
    signing: PqdsaKeyPair,
    http: reqwest::Client,
    down_http: reqwest::Client,
    access: Mutex<Access>,
}
struct Access {
    connect_ms: u128,
    reconnects: u64,
    failure: Option<String>,
    online: bool,
    devices: Devices,
    invite: Option<Invitation>,
}
struct Invitation {
    token: String,
    expires: Instant,
    cli: BufReader<UnixStream>,
}

impl Host {
    async fn manage(&self, listener: UnixListener) -> Result<()> {
        loop {
            let expiry = self
                .access
                .lock()
                .unwrap()
                .invite
                .as_ref()
                .map(|i| i.expires);
            let (socket, _) = if let Some(deadline) = expiry {
                match tokio::time::timeout_at(deadline, listener.accept()).await {
                    Ok(result) => result?,
                    Err(_) => {
                        self.access.lock().unwrap().invite = None;
                        continue;
                    }
                }
            } else {
                listener.accept().await?
            };
            let mut cli = BufReader::new(socket);
            let mut line = String::new();
            if !matches!(
                timeout(Duration::from_secs(3), cli.read_line(&mut line)).await,
                Ok(Ok(1..))
            ) {
                continue;
            }
            let Ok(cmd) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let disable = cmd == "disable";
            let mut invite = None;
            let response = if disable {
                remove_config(&self.dir)?;
                "Relay disabled. Restart the daemon when idle to remove the supervised bridge."
                    .to_owned()
            } else if cmd == "status" {
                let access = self.access.lock().unwrap();
                format!(
                    "{} · {} · {} · {} devices · {} · {} reconnects",
                    self.settings.name,
                    if access.online { "online" } else { "offline" },
                    self.settings.browser_endpoints().0,
                    access.devices.len(),
                    access
                        .failure
                        .clone()
                        .unwrap_or_else(|| format!("control {} ms", access.connect_ms)),
                    access.reconnects,
                )
            } else if let Some(id) = cmd["revoke"].as_str() {
                match revoke(&self.dir, &mut self.access.lock().unwrap().devices, id) {
                    Ok(true) => "Device revoked".into(),
                    Ok(false) => "error unknown device".into(),
                    Err(e) => format!("error {e}"),
                }
            } else if cmd["pair"] == true {
                let app = cmd["app"]
                    .as_str()
                    .or(self.settings.app.as_deref())
                    .or(cmd["default_app"].as_str())
                    .ok_or_else(|| "set [relay].app_url or pass relay pair --app-url".to_string())
                    .and_then(app_origin);
                match app {
                    Err(e) => format!("error {e}"),
                    Ok(_) if !self.access.lock().unwrap().online => "error relay is offline".into(),
                    Ok(app) => {
                        let token = B64.encode(rand::random::<[u8; 32]>());
                        let offer = self.settings.offer(&token);
                        invite = Some(token);
                        format!("{}/#offer={}", app, B64.encode(offer.to_string()))
                    }
                }
            } else {
                "error unknown management request".into()
            };
            if cli
                .get_mut()
                .write_all(format!("{response}\n").as_bytes())
                .await
                .is_ok()
                && let Some(token) = invite
            {
                self.access.lock().unwrap().invite = Some(Invitation {
                    token,
                    cli,
                    expires: Instant::now() + INVITE_TTL,
                });
            }
            if disable {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod owner_tests {
    use super::*;

    fn register(state: &Path, site: &str) -> PathBuf {
        let dir = site_dir(state, site);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.json"), "{}").unwrap();
        dir
    }

    #[test]
    fn managed_connectors_select_distinct_registrations() {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            args: Args,
        }
        let state = tempfile::tempdir().unwrap();
        let default = register(state.path(), "default");
        let work = register(state.path(), "work");
        assert_eq!(default, state.path().join("relay"));
        let mut daemon = Daemon::default();
        let configs = configure(state.path(), &mut daemon).unwrap();
        assert_eq!(daemon.bridge.len(), 2);
        for bridge in &daemon.bridge {
            let cli = Cli::try_parse_from(&bridge.args[2..]).unwrap();
            assert!(matches!(cli.args.action, Action::Connect));
            assert_eq!(
                configs[&bridge.name],
                site_dir(state.path(), &cli.args.site).join("config.json")
            );
        }
        assert!(Cli::try_parse_from(["relay", "pair", "--site", "../work"]).is_err());
        remove_config(&work).unwrap();
        assert!(!configs["praxis-relay-work"].exists());
        assert!(configs["praxis-relay"].exists());
        assert_eq!(registrations(state.path()).sites.len(), 1);
    }

    #[test]
    fn connector_unlocks_even_if_a_duplicate_descriptor_survives() {
        let dir = tempfile::tempdir().unwrap();
        let guard = lock(dir.path()).unwrap();
        let _duplicate = guard.0.try_clone().unwrap();
        assert!(lock(dir.path()).is_err());
        drop(guard);
        let _next = lock(dir.path()).unwrap();
    }

    #[tokio::test]
    async fn broken_registration_does_not_block_startup_or_revocation() {
        let state = tempfile::tempdir().unwrap();
        let default = register(state.path(), "default");
        let devices = serde_json::from_str(r#"{"a":{"key":"a"}}"#).unwrap();
        store_devices(&default, &devices).unwrap();
        let work = site_dir(state.path(), "work");
        fs::create_dir_all(&work).unwrap();
        // A symlink loop makes the metadata lookup fail even when running as root.
        std::os::unix::fs::symlink("config.json", work.join("config.json")).unwrap();
        let mut daemon = Daemon::default();
        configure(state.path(), &mut daemon).unwrap();
        assert_eq!(daemon.bridge.len(), 1);
        assert_eq!(daemon.bridge[0].name, "praxis-relay");
        let error = revoke_all(state.path(), "a").await.unwrap_err();
        assert!(error.to_string().contains("work:"));
        assert!(load_devices(&default).unwrap().is_empty());
    }

    #[test]
    fn long_site_can_exceed_socket_limit_while_default_fits() {
        let state = PathBuf::from(format!("/{}", "x".repeat(59)));
        check_socket(&control_socket(&site_dir(&state, "default"))).unwrap();
        let site = site_name(&"w".repeat(32)).unwrap();
        let socket = control_socket(&site_dir(&state, &site));
        assert_eq!(socket.as_os_str().len(), 109);
        assert!(check_socket(&socket).is_err());
    }

    #[tokio::test]
    async fn revoke_visits_other_sites_even_when_one_is_unavailable() {
        let state = tempfile::tempdir().unwrap();
        let default = register(state.path(), "default");
        let work = register(state.path(), "work");
        let devices: Devices =
            serde_json::from_str(r#"{"a":{"key":"a"},"b":{"key":"b"}}"#).unwrap();
        store_devices(&default, &devices).unwrap();
        store_devices(&work, &devices).unwrap();
        let busy = lock(&default).unwrap();
        let error = revoke_all(state.path(), "a").await.unwrap_err();
        assert!(error.to_string().contains("default"));
        assert!(load_devices(&default).unwrap().contains_key("a"));
        assert!(!load_devices(&work).unwrap().contains_key("a"));
        drop(busy);
        revoke_all(state.path(), "a").await.unwrap();
        for dir in [default, work] {
            let remaining = load_devices(&dir).unwrap();
            assert_eq!(remaining.len(), 1);
            assert_eq!(remaining["b"].key, "b");
        }
    }

    #[test]
    fn revoke_cancels_only_that_device_and_persists_removal() {
        let dir = tempfile::tempdir().unwrap();
        let mut devices: Devices =
            serde_json::from_str(r#"{"a":{"key":"a"},"b":{"key":"b"}}"#).unwrap();
        let a = devices["a"].clone();
        let b = devices["b"].clone();
        revoke(dir.path(), &mut devices, "a").unwrap();
        assert!(a.revoked.is_cancelled());
        assert!(!b.revoked.is_cancelled());
        let stored = load_devices(dir.path()).unwrap();
        assert!(!stored.contains_key("a"));
        assert_eq!(stored["b"].key, "b");
        assert!(serde_json::from_str::<Device>(r#"{"key":"old","allow":["read"]}"#).is_err());
    }
}

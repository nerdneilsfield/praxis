//! The relay connector is a supervised bridge. Only this process has access
//! to both the local RPC socket and the endpoint's private Noise key.
mod channel;
mod gateway;

use crate::{
    Result,
    config::{self, Bridge, Daemon, Permission, Remote},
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

#[derive(Subcommand)]
pub enum Action {
    /// Register this host. Takes effect on the next daemon start.
    Enable {
        /// HTTP or HTTPS URL for registration, control and uploads (optional port)
        #[arg(long, value_parser = endpoint)]
        relay_url: String,
        /// Optional HTTP or HTTPS download URL served by the same relay
        #[arg(long, value_parser = endpoint)]
        down_url: Option<String>,
        /// Override [relay].app_url for this registration (HTTPS or loopback HTTP)
        #[arg(long, value_parser = app_origin)]
        app_url: Option<String>,
        #[arg(long, default_value = "Praxis")]
        name: String,
    },
    /// Run the connector in the foreground (normally managed by the daemon)
    Connect,
    /// Issue a single-use invitation and confirm the browser fingerprint
    Pair {
        /// Use this trusted Web origin for this invitation only
        #[arg(long, value_parser = app_origin)]
        app_url: Option<String>,
        /// Allow messages, uploads and cancellation in trusted projects
        #[arg(long)]
        message: bool,
        /// Allow answering pending decisions
        #[arg(long)]
        decide: bool,
    },
    /// Show local registration and connectivity
    Status,
    /// List approved devices and their permissions
    Devices,
    /// Immediately disconnect and forget an approved browser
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
    relay: String,
    down: String,
    app: Option<String>,
    name: String,
    route: String,
    secret: String,
    private: String,
    signing_seed: String,
    public: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Device {
    key: String,
    permissions: Vec<String>,
    #[serde(skip)]
    revoked: CancellationToken,
}

type Devices = BTreeMap<String, Device>;

pub(crate) fn configure(state: &Path, daemon: &mut Daemon) -> Result<()> {
    if !state.join("relay/config.json").is_file() {
        return Ok(());
    }
    if daemon.bridge.iter().any(|b| b.name == "praxis-relay")
        || daemon
            .remote
            .iter()
            .any(|r| r.channel == "relay" && r.user == "browser")
    {
        return Err(
            "the managed relay reserves bridge praxis-relay and remote relay/browser".into(),
        );
    }
    daemon.remote.push(Remote {
        channel: "relay".into(),
        user: "browser".into(),
        allow: vec![Permission::Read, Permission::Message, Permission::Decide],
    });
    daemon.bridge.push(Bridge {
        name: "praxis-relay".into(),
        command: std::env::current_exe()?.to_string_lossy().into_owned(),
        args: vec![
            "--state-dir".into(),
            state.to_string_lossy().into_owned(),
            "relay".into(),
            "connect".into(),
        ],
        env: BTreeMap::from([("PRAXIS_REMOTE".into(), String::new())]),
        login_shell: Some(false),
    });
    Ok(())
}

fn lock(dir: &Path) -> Result<fs::File> {
    let file = fs::File::create(dir.join("lock"))?;
    file.try_lock()
        .map_err(|_| "connector is already running")?;
    Ok(file)
}
fn load_devices(dir: &Path) -> Result<Devices> {
    Ok(serde_json::from_slice(&fs::read(
        dir.join("devices.json"),
    )?)?)
}
fn store_devices(dir: &Path, devices: &Devices) -> Result<()> {
    config::write_atomic(&dir.join("devices.json"), &serde_json::to_vec(devices)?)
}
fn remove_config(dir: &Path) -> Result<()> {
    fs::remove_file(dir.join("config.json"))?;
    store_devices(dir, &Devices::new())
}
fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(12))
        .read_timeout(Duration::from_secs(70))
        .build()?)
}

pub async fn run(action: Action, state: &Path, config: Option<&Path>) -> Result<()> {
    let dir = state.join("relay");
    let path = dir.join("config.json");
    let socket = dir.join("ctl");
    if let Action::Enable {
        relay_url,
        down_url,
        app_url,
        name,
    } = action
    {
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
        } else if down_url
            .as_deref()
            .is_some_and(|url| url.starts_with("http://"))
        {
            eprintln!("Warning: HTTP downloads expose connection tickets to the network.");
        }
        let mut request = http()?.post(format!("{relay_url}/v1/register"));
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
            "Relay registered. Start the daemon, or restart it when idle, then run praxis relay pair. Devices default to read access to all trusted projects."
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
            let host = Arc::new(Host {
                signing: PqdsaKeyPair::from_seed(
                    &ML_DSA_65_SIGNING,
                    &B64.decode(&settings.signing_seed)?,
                )?,
                settings,
                dir: dir.clone(),
                state: state.to_owned(),
                http: http()?,
                access: Mutex::new(Access {
                    online: false,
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
            for (id, d) in devices {
                println!("{id}  {}", d.permissions.join(", "));
            }
            Ok(())
        }
        action => {
            let connection = match UnixStream::connect(&socket).await {
                Ok(s) => s,
                Err(_) => {
                    if matches!(action, Action::Status) {
                        let settings: Settings = serde_json::from_slice(&fs::read(&path)?)?;
                        println!("Registered · connector offline · {}", settings.relay);
                        return Ok(());
                    }
                    let _lock = lock(&dir)?;
                    return match action {
                        Action::Disable => remove_config(&dir),
                        Action::Revoke { device } => {
                            revoke(&dir, &mut load_devices(&dir)?, &device)
                        }
                        _ => Err("connector offline; start the daemon with relay enabled".into()),
                    };
                }
            };
            let mut stream = BufReader::new(connection);
            let cmd = match action {
                Action::Pair {
                    message,
                    decide,
                    app_url,
                } => {
                    let default_app = Daemon::load(config)?.relay.app_url;
                    let mut permissions = vec!["read"];
                    if message {
                        permissions.push("message");
                    }
                    if decide {
                        permissions.push("decide");
                    }
                    eprintln!("All trusted projects · {}", permissions.join(", "));
                    json!({"pair":permissions, "app":app_url, "default_app":default_app})
                }
                Action::Disable => json!("disable"),
                Action::Status => json!("status"),
                Action::Revoke { device } => json!({"revoke":device}),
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
                    eprint!("Confirm browser fingerprint {id} [y/N] ");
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

fn revoke(dir: &Path, devices: &mut Devices, id: &str) -> Result<()> {
    let mut changed = devices.clone();
    let device = changed.remove(id).ok_or("unknown device")?;
    store_devices(dir, &changed)?;
    *devices = changed;
    device.revoked.cancel();
    Ok(())
}

struct Host {
    dir: PathBuf,
    state: PathBuf,
    settings: Settings,
    signing: PqdsaKeyPair,
    http: reqwest::Client,
    access: Mutex<Access>,
}
struct Access {
    online: bool,
    devices: Devices,
    invite: Option<Invitation>,
}
struct Invitation {
    token: String,
    expires: Instant,
    permissions: Vec<String>,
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
                    "{} · {} · {} · {} devices",
                    self.settings.name,
                    if access.online { "online" } else { "offline" },
                    self.settings.relay,
                    access.devices.len()
                )
            } else if let Some(id) = cmd["revoke"].as_str() {
                match revoke(&self.dir, &mut self.access.lock().unwrap().devices, id) {
                    Ok(()) => "Device revoked".into(),
                    Err(e) => format!("error {e}"),
                }
            } else if let Ok(permissions) =
                serde_json::from_value::<Vec<String>>(cmd["pair"].clone())
            {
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
                        let mut offer = json!({
                            "v": 2,
                            "relay": self.settings.relay,
                            "route": self.settings.route,
                            "key": self.settings.public,
                            "invite": token,
                            "name": self.settings.name,
                        });
                        if self.settings.down != self.settings.relay {
                            offer["down"] = json!(self.settings.down);
                        }
                        invite = Some((token, permissions));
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
                && let Some((token, permissions)) = invite
            {
                self.access.lock().unwrap().invite = Some(Invitation {
                    token,
                    permissions,
                    cli,
                    expires: Instant::now() + Duration::from_secs(180),
                });
            }
            if disable {
                return Ok(());
            }
        }
    }
}

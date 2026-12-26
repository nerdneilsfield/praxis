use super::{B64, Device, Host, gateway, store_devices};
use crate::Result;
use base64::Engine;
use futures_util::{FutureExt, StreamExt, TryStreamExt, stream::FuturesUnordered};
use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::{Instant, timeout, timeout_at},
};
use tokio_util::io::StreamReader;

const MAX_MESSAGE: usize = 16 * 1024 * 1024;
const CHUNK: usize = 60_000;
const BATCH: usize = 256 * 1024;
const HEARTBEAT: Duration = Duration::from_secs(25);
type Keys = Mutex<snow::TransportState>;

pub(super) fn builder() -> Result<snow::Builder<'static>> {
    Ok(snow::Builder::new(
        "Noise_NK_25519_ChaChaPoly_SHA256".parse()?,
    ))
}

#[derive(Deserialize)]
struct Notice {
    id: String,
    ticket: String,
}

async fn download(host: &Host, path: &str, ticket: &str) -> Result<impl AsyncRead + Unpin + use<>> {
    let base = if path == "control" {
        &host.settings.relay
    } else {
        &host.settings.down
    };
    let response = host
        .http
        .get(format!("{base}/v1/{path}"))
        .bearer_auth(ticket)
        .send()
        .await?
        .error_for_status()?;
    if response.status() != 200 {
        return Err("invalid relay response".into());
    }
    Ok(StreamReader::new(
        response.bytes_stream().map_err(io::Error::other),
    ))
}

pub(super) async fn control(host: Arc<Host>) -> Result<()> {
    let mut delay = 1;
    loop {
        if let Ok(stream) = download(&host, "control", &host.settings.secret).await {
            host.access.lock().unwrap().online = true;
            let mut notices = BufReader::new(stream).lines();
            let mut clients = FuturesUnordered::new();
            loop {
                tokio::select! {
                    notice=notices.next_line()=>{
                        let Ok(Some(line))=notice else {break};
                        delay=1;
                        if line.is_empty(){continue;}
                        let Ok(offer)=serde_json::from_str::<Notice>(&line) else{break};
                        if clients.len()<8 {clients.push(session(&host,offer));}
                    }
                    Some(result)=clients.next(),if !clients.is_empty()=>{
                        if result.is_err(){tracing::debug!("relay session closed");}
                    }
                }
            }
            let mut access = host.access.lock().unwrap();
            access.online = false;
            access.invite = None;
        }
        tokio::time::sleep(Duration::from_secs(delay)).await;
        delay = (delay * 2).min(30);
    }
}

struct Upload<'a> {
    host: &'a Host,
    ticket: String,
    sequence: u64,
}
impl Upload<'_> {
    async fn post(&mut self, bytes: Vec<u8>) -> Result<()> {
        let status = self
            .host
            .http
            .post(format!("{}/v1/up", self.host.settings.relay))
            .bearer_auth(&self.ticket)
            .header("x-sequence", self.sequence)
            .header("content-type", "application/octet-stream")
            .timeout(Duration::from_secs(30))
            .body(bytes)
            .send()
            .await?
            .status();
        if status != 204 {
            return Err("relay upload rejected".into());
        }
        self.sequence += 1;
        Ok(())
    }
    async fn send(&mut self, keys: &Keys, bytes: &[u8]) -> Result<()> {
        let mut batch = Vec::new();
        self.append(keys, &mut batch, bytes).await?;
        self.post(batch).await
    }
    async fn append(&mut self, keys: &Keys, batch: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_MESSAGE {
            return Err("oversized RPC message".into());
        }
        let mut rest = bytes;
        loop {
            let (part, next) = rest.split_at(rest.len().min(CHUNK));
            let mut clear = Vec::with_capacity(1 + part.len());
            clear.push(u8::from(!next.is_empty()));
            clear.extend_from_slice(part);
            let size = clear.len() + 16;
            if batch.len() + 2 + size > BATCH {
                self.post(std::mem::take(batch)).await?;
            }
            batch.extend_from_slice(&(size as u16).to_be_bytes());
            let start = batch.len();
            batch.resize(start + size, 0);
            keys.lock()
                .unwrap()
                .write_message(&clear, &mut batch[start..])?;
            if next.is_empty() {
                return Ok(());
            }
            rest = next;
        }
    }
}

async fn record(reader: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>> {
    let size = reader.read_u16().await? as usize;
    let mut data = vec![0; size];
    reader.read_exact(&mut data).await?;
    Ok(data)
}
async fn receive(
    reader: &mut (impl AsyncRead + Unpin),
    keys: &Keys,
    limit: usize,
) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    loop {
        let encrypted = record(reader).await?;
        if !(17..=CHUNK + 17).contains(&encrypted.len())
            || encrypted.len() - 17 > limit - data.len()
        {
            return Err("invalid relay record size".into());
        }
        let mut clear = vec![0; encrypted.len() - 16];
        keys.lock().unwrap().read_message(&encrypted, &mut clear)?;
        data.extend_from_slice(&clear[1..]);
        match clear[0] {
            0 => return Ok(data),
            1 if clear.len() > 1 => (),
            _ => return Err("invalid record flag".into()),
        }
    }
}

#[derive(Deserialize)]
struct Proof {
    key: String,
    signature: String,
    invite: Option<String>,
}
async fn handshake(
    host: &Host,
    id: &str,
    up: &mut Upload<'_>,
    reader: &mut (impl AsyncRead + Unpin),
) -> Result<(Keys, Proof, String)> {
    let key = B64.decode(&host.settings.private)?;
    let prologue = format!("praxis-relay/1/{}/{id}", host.settings.route);
    let mut state = builder()?
        .prologue(prologue.as_bytes())?
        .local_private_key(&key)?
        .build_responder()?;
    let first = record(reader).await?;
    if first.len() != 48 || state.read_message(&first, &mut [])? != 0 {
        return Err("invalid handshake".into());
    }
    let mut second = vec![0; 50];
    let size = state.write_message(&[], &mut second[2..])?;
    second[..2].copy_from_slice(&(size as u16).to_be_bytes());
    up.post(second).await?;
    let hash = state.get_handshake_hash().to_vec();
    let keys = Mutex::new(state.into_transport_mode()?);
    let proof: Proof = serde_json::from_slice(&receive(reader, &keys, 2048).await?)?;
    let public = B64.decode(&proof.key)?;
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &public)
        .verify(&hash, &B64.decode(&proof.signature)?)
        .map_err(|_| "device proof rejected")?;
    let fingerprint = Sha256::digest(&public)[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((keys, proof, fingerprint))
}

async fn authorize(
    up: &mut Upload<'_>,
    reader: &mut (impl AsyncRead + Unpin),
    keys: &Keys,
    proof: Proof,
    id: &str,
) -> Result<Device> {
    let host = up.host;
    let denied = "unknown device or invalid invitation";
    let mut invitation = {
        let mut access = host.access.lock().unwrap();
        if let Some(d) = access.devices.get(id).filter(|d| d.key == proof.key) {
            return Ok(d.clone());
        }
        access
            .invite
            .take_if(|i| i.expires > Instant::now() && Some(&i.token) == proof.invite.as_ref())
            .ok_or(denied)?
    };
    invitation
        .cli
        .get_mut()
        .write_all(format!("confirm {id}\n").as_bytes())
        .await?;
    let mut answer = String::new();
    let confirmation = timeout_at(invitation.expires, invitation.cli.read_line(&mut answer));
    tokio::pin!(confirmation);
    loop {
        tokio::select! {
            result = &mut confirmation => {result??; break;}
            _ = tokio::time::sleep(HEARTBEAT) => up.send(keys,&[]).await?,
        }
    }
    if answer.trim() != "y" {
        invitation
            .cli
            .get_mut()
            .write_all(b"error pairing declined\n")
            .await?;
        return Err(denied.into());
    }
    // A streaming proxy may not report that the tab closed during approval.
    // Check that this browser is still present before recording the grant.
    let challenge = B64.encode(rand::random::<[u8; 16]>());
    let deadline = invitation
        .expires
        .min(Instant::now() + Duration::from_secs(12));
    timeout_at(deadline, async {
        up.send(keys, json!({"confirm":challenge}).to_string().as_bytes())
            .await?;
        loop {
            let response = receive(reader, keys, 256).await?;
            if response.is_empty() {
                continue;
            }
            if response != challenge.as_bytes() {
                return Err(denied.into());
            }
            return Result::Ok(());
        }
    })
    .await??;
    let device = Device {
        key: proof.key,
        permissions: invitation.permissions,
        revoked: Default::default(),
    };
    {
        let mut access = host.access.lock().unwrap();
        let mut changed = access.devices.clone();
        changed.insert(id.to_owned(), device.clone());
        store_devices(&host.dir, &changed)?;
        access.devices = changed;
    }
    invitation
        .cli
        .get_mut()
        .write_all(format!("Paired {id}\n").as_bytes())
        .await?;
    Ok(device)
}

async fn session(host: &Host, offer: Notice) -> Result<()> {
    let mut reader = download(host, "down", &offer.ticket).await?;
    let mut up = Upload {
        host,
        ticket: offer.ticket,
        sequence: 0,
    };
    let (keys, proof, id) = timeout(
        Duration::from_secs(30),
        handshake(host, &offer.id, &mut up, &mut reader),
    )
    .await??;
    let device = match authorize(&mut up, &mut reader, &keys, proof, &id).await {
        Ok(device) => device,
        Err(err) => {
            up.send(&keys, br#"{"error":"Device authorization denied"}"#)
                .await?;
            return Err(err);
        }
    };
    let bridge = async {
        let socket = UnixStream::connect(crate::daemon::socket_path(&host.state)).await?;
        let (rx, mut tx) = socket.into_split();
        up.send(
            &keys,
            json!({"permissions":device.permissions})
                .to_string()
                .as_bytes(),
        )
        .await?;
        let (errors, mut rejects) = tokio::sync::mpsc::channel::<String>(8);
        let input = async {
            loop {
                let message = receive(&mut reader, &keys, MAX_MESSAGE).await?;
                if !message.is_empty() {
                    let request = serde_json::from_slice(&message)?;
                    match gateway::request(request, &device, &id) {
                        Ok(value) => tx.write_all(format!("{value}\n").as_bytes()).await?,
                        Err(error) => errors.send(error.to_string()).await?,
                    }
                }
            }
        };
        let output = async {
            let mut lines = BufReader::new(rx).lines();
            loop {
                let line = tokio::select! {
                    result=lines.next_line()=>result?.ok_or("daemon disconnected")?,
                    Some(error)=rejects.recv()=>error,
                    _=tokio::time::sleep(HEARTBEAT)=>String::new(),
                };
                let mut batch = Vec::new();
                up.append(&keys, &mut batch, line.as_bytes()).await?;
                // Coalesce buffered events without delaying a single response.
                while batch.len() < BATCH {
                    let Some(Ok(Some(next))) = lines.next_line().now_or_never() else {
                        break;
                    };
                    up.append(&keys, &mut batch, next.as_bytes()).await?;
                }
                up.post(batch).await?;
            }
        };
        tokio::select! {result=input=>result,result=output=>result}
    };
    tokio::select! {biased; _=device.revoked.cancelled()=>Ok(()),result=bridge=>result}
}

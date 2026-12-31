use super::{B64, Device, Host, store_devices};
use crate::Result;
use aws_lc_rs::{
    kem::{EncapsulationKey, ML_KEM_768},
    signature::{
        ECDSA_P256_SHA256_FIXED, KeyPair, ML_DSA_65, ML_DSA_65_SIGNING, UnparsedPublicKey,
    },
};
use base64::Engine;
use futures_util::{FutureExt, StreamExt, TryStreamExt, stream::FuturesUnordered};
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
const MIN_BATCH: usize = 64 * 1024;
const MAX_BATCH: usize = 256 * 1024;
// Final records smaller than 2 KiB can hide their exact length within 128-byte buckets.
const PAD_LIMIT: usize = 2048;
const PAD_BLOCK: usize = 128;
type Keys = Mutex<snow::TransportState>;

fn heartbeat() -> Duration {
    Duration::from_millis(rand::random_range(25_000..=35_000))
}

pub(super) fn builder() -> Result<snow::Builder<'static>> {
    Ok(snow::Builder::new(
        "Noise_NKpsk2_25519_ChaChaPoly_SHA256".parse()?,
    ))
}

#[derive(Deserialize)]
struct Notice {
    id: String,
    ticket: String,
}

async fn download(host: &Host, path: &str, ticket: &str) -> Result<impl AsyncRead + Unpin + use<>> {
    let (base, client) = if path == "control" {
        (&host.settings.relay, &host.http)
    } else {
        (&host.settings.down, &host.down_http)
    };
    let mut request = client.get(format!("{base}/v1/{path}"));
    if path == "control" {
        request = request.header("x-praxis-connector", &host.instance);
    }
    let response = request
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
    let mut delay = 1000_u64;
    let mut clients = FuturesUnordered::new();
    let mut wait = Duration::ZERO;
    loop {
        // Keep polling established owner channels during backoff and the next GET.
        let pause = wait;
        let reconnect = async {
            tokio::time::sleep(pause).await;
            let start = Instant::now();
            let result = download(&host, "control", &host.settings.secret).await;
            (result, start.elapsed())
        };
        tokio::pin!(reconnect);
        let (result, elapsed) = loop {
            tokio::select! {
                result = &mut reconnect => break result,
                Some(_) = clients.next(), if !clients.is_empty() => {}
            }
        };
        let error = match result {
            Ok(stream) => {
                {
                    let mut access = host.access.lock().unwrap();
                    access.online = true;
                    access.connect_ms = elapsed.as_millis();
                    access.failure = None;
                }
                let mut notices = BufReader::new(stream).take(512);
                let mut line = Vec::with_capacity(192);
                loop {
                    tokio::select! {
                        notice = notices.read_until(b'\n', &mut line) => {
                            if notice.is_err() || line.last() != Some(&b'\n') {
                                break "control stream closed".to_owned();
                            }
                            notices.set_limit(512);
                            delay = 1000;
                            if line.len() > 1 {
                                let Ok(offer) = serde_json::from_slice::<Notice>(&line) else {
                                    break "invalid control notice".to_owned();
                                };
                                if clients.len() < 8 { clients.push(session(&host, offer)); }
                            }
                            line.clear();
                        }
                        Some(result) = clients.next(), if !clients.is_empty() => {
                            if result.is_err() { tracing::debug!("relay session closed"); }
                        }
                    }
                }
            }
            Err(error) => match error.downcast_ref::<reqwest::Error>() {
                Some(e) if e.is_timeout() => "control timeout".to_owned(),
                Some(e) if e.is_connect() => "control connection failed".to_owned(),
                Some(e) if e.is_status() => format!("control HTTP {}", e.status().unwrap()),
                _ => "control request failed".to_owned(),
            },
        };
        let mut access = host.access.lock().unwrap();
        access.online = false;
        access.invite = None;
        access.failure = Some(error);
        access.reconnects += 1;
        wait = Duration::from_millis(rand::random_range(delay / 2..=delay));
        delay = (delay * 2).min(30_000);
    }
}

struct Upload<'a> {
    host: &'a Host,
    ticket: String,
    sequence: u64,
    batch_limit: usize,
    padding: bool,
}
impl Upload<'_> {
    async fn post(&mut self, bytes: Vec<u8>) -> Result<()> {
        let size = bytes.len();
        let start = Instant::now();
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
        // Target about four seconds of upload, ignoring small RPCs and heartbeats.
        if size >= CHUNK {
            let ms = start.elapsed().as_millis().max(1) as usize;
            self.batch_limit = (size * 4_000 / ms).clamp(MIN_BATCH, MAX_BATCH);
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
            let clear = if self.padding && bytes.len() < PAD_LIMIT {
                // Flag 2, padding count, content, zeroes. All fields are inside the AEAD.
                let size = (part.len() + 2).next_multiple_of(PAD_BLOCK);
                let mut clear = vec![0; size];
                clear[0] = 2;
                clear[1] = (size - part.len() - 2) as u8;
                clear[2..2 + part.len()].copy_from_slice(part);
                clear
            } else {
                let mut clear = Vec::with_capacity(1 + part.len());
                clear.push(u8::from(!next.is_empty()));
                clear.extend_from_slice(part);
                clear
            };
            let size = clear.len() + 16;
            if batch.len() + 2 + size > self.batch_limit {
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
        // Keep the small proof/confirmation limits effective before decryption too.
        if !(17..=CHUNK + 17).contains(&encrypted.len())
            || encrypted.len() > limit - data.len() + 17 + PAD_BLOCK
        {
            return Err("invalid relay record size".into());
        }
        let mut clear = vec![0; encrypted.len() - 16];
        keys.lock().unwrap().read_message(&encrypted, &mut clear)?;
        let content = match clear.as_slice() {
            [0, tail @ ..] => tail,
            [1, tail @ ..] if !tail.is_empty() => tail,
            [2, pad, tail @ ..]
                if data.is_empty()
                    && (*pad as usize) < PAD_BLOCK
                    && (*pad as usize) <= tail.len() =>
            {
                &tail[..tail.len() - *pad as usize]
            }
            _ => return Err("invalid relay record".into()),
        };
        if content.len() > limit - data.len() {
            return Err("oversized RPC message".into());
        }
        data.extend_from_slice(content);
        if clear[0] != 1 {
            return Ok(data);
        }
    }
}

#[derive(Deserialize)]
struct Proof {
    key: String,
    signature: String,
    invite: Option<String>,
    #[serde(default)]
    padding: bool,
}
async fn handshake(
    host: &Host,
    id: &str,
    up: &mut Upload<'_>,
    reader: &mut (impl AsyncRead + Unpin),
) -> Result<(Keys, Proof, String)> {
    let key = B64.decode(&host.settings.private)?;
    let prologue = format!("praxis-relay/2/{}/{id}", host.settings.route);
    let mut state = builder()?
        .prologue(prologue.as_bytes())?
        .local_private_key(&key)?
        .build_responder()?;
    let first = record(reader).await?;
    let mut kem_public = [0; 1184];
    if first.len() != 48 + kem_public.len()
        || state.read_message(&first, &mut kem_public)? != kem_public.len()
    {
        return Err("invalid handshake".into());
    }
    // Carry the KEM ciphertext before message 2 so the browser can set the
    // NKpsk2 secret before processing that message. Never accept a PSK-less peer.
    let (ciphertext, secret) = EncapsulationKey::new(&ML_KEM_768, &kem_public)?.encapsulate()?;
    state.set_psk(2, secret.as_ref())?;
    let mut second = [0; 48];
    let size = state.write_message(&[], &mut second)?;
    let hash = state.get_handshake_hash().to_vec();
    let mut transport = state.into_transport_mode()?;
    let mut batch = Vec::new();
    batch.extend_from_slice(&((ciphertext.as_ref().len() + size) as u16).to_be_bytes());
    batch.extend_from_slice(ciphertext.as_ref());
    batch.extend_from_slice(&second[..size]);

    // Authenticate the host before the browser releases any device data.
    let signed = [
        b"praxis-relay/2/host".as_slice(),
        &hash,
        ciphertext.as_ref(),
    ]
    .concat();
    let mut signature = vec![0; ML_DSA_65_SIGNING.signature_len()];
    let len = host.signing.sign(&signed, &mut signature)?;
    let identity = [host.signing.public_key().as_ref(), &signature[..len]].concat();
    let encrypted = identity.len() + 16;
    batch.extend_from_slice(&(encrypted as u16).to_be_bytes());
    let start = batch.len();
    batch.resize(start + encrypted, 0);
    transport.write_message(&identity, &mut batch[start..])?;
    up.post(batch).await?;
    let keys = Mutex::new(transport);
    let proof: Proof = serde_json::from_slice(&receive(reader, &keys, 8192).await?)?;
    let fingerprint = verify_device(&proof, &hash)?;
    Ok((keys, proof, fingerprint))
}

fn verify_device(proof: &Proof, hash: &[u8]) -> Result<String> {
    let public = B64.decode(&proof.key)?;
    let signature = B64.decode(&proof.signature)?;
    if public.len() != 65 + ML_DSA_65_SIGNING.public_key_len()
        || public[0] != 4
        || signature.len() != 64 + ML_DSA_65_SIGNING.signature_len()
    {
        return Err("invalid device proof".into());
    }
    let signed = [b"praxis-relay/2/device".as_slice(), hash, &public].concat();
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &public[..65])
        .verify(&signed, &signature[..64])?;
    UnparsedPublicKey::new(&ML_DSA_65, &public[65..]).verify(&signed, &signature[64..])?;
    Ok(Sha256::digest(&public)[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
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
            _ = tokio::time::sleep(heartbeat()) => up.send(keys,&[]).await?,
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
        revoked: Default::default(),
    };
    {
        let mut access = host.access.lock().unwrap();
        let mut changed = access.devices.clone();
        changed.insert(id.to_owned(), device.clone());
        store_devices(&host.dir, &changed)?;
        access.devices = changed;
        tracing::info!(target: "praxis::audit", device = id, "owner paired");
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
        batch_limit: MIN_BATCH,
        padding: false,
    };
    let (keys, proof, id) = timeout(
        Duration::from_secs(30),
        handshake(host, &offer.id, &mut up, &mut reader),
    )
    .await??;
    up.padding = proof.padding;
    let device = match authorize(&mut up, &mut reader, &keys, proof, &id).await {
        Ok(device) => device,
        Err(err) => {
            up.send(&keys, br#"{"error":"Device authorization denied"}"#)
                .await?;
            return Err(err);
        }
    };
    tracing::info!(target: "praxis::audit", device = %id, "owner authenticated");
    let bridge = async {
        // Bind the HTTP pool, download tokens and forwarded sockets to this channel.
        #[cfg(feature = "web")]
        let web = super::web::Gateway::new(&host.state, host.web_config.as_deref());
        let socket = UnixStream::connect(crate::daemon::socket_path(&host.state)).await?;
        let (rx, mut tx) = socket.into_split();
        let ready = json!({"owner":true, "padding":up.padding});
        up.send(&keys, ready.to_string().as_bytes()).await?;
        let (_responses, mut replies) = tokio::sync::mpsc::channel::<String>(8);
        let input = async {
            #[cfg(feature = "web")]
            let mut requests = super::web::Requests::default();
            loop {
                let message = receive(&mut reader, &keys, MAX_MESSAGE).await?;
                if message.is_empty() {
                    continue;
                }
                let mut frame: serde_json::Value = serde_json::from_slice(&message)?;
                #[cfg(feature = "web")]
                if let Some(http) = frame.get_mut("http") {
                    requests.handle(&web, http.take(), &_responses, &id).await?;
                    continue;
                }
                praxis_policy::owner::browser_frame(&mut frame, None, Some(&id));
                tx.write_all(format!("{frame}\n").as_bytes()).await?;
            }
        };
        let output = async {
            let mut lines = BufReader::with_capacity(64 * 1024, rx).lines();
            loop {
                let line = tokio::select! {
                    result=lines.next_line()=>result?.ok_or("daemon disconnected")?,
                    Some(response)=replies.recv()=>response,
                    _=tokio::time::sleep(heartbeat())=>String::new(),
                };
                let mut batch = Vec::new();
                up.append(&keys, &mut batch, line.as_bytes()).await?;
                // After a POST, let the other source compete again.
                let sequence = up.sequence;
                while up.sequence == sequence && batch.len() < up.batch_limit {
                    let next = match lines.next_line().now_or_never() {
                        Some(Ok(Some(line))) => line,
                        Some(_) => break,
                        None => match replies.try_recv() {
                            Ok(response) => response,
                            Err(_) => break,
                        },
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

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::{
        rand::SystemRandom,
        signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, PqdsaKeyPair},
    };

    #[test]
    fn device_requires_both_signatures_on_the_current_handshake() {
        let ec = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        let pq = PqdsaKeyPair::generate(&ML_DSA_65_SIGNING).unwrap();
        let public = [ec.public_key().as_ref(), pq.public_key().as_ref()].concat();
        let hash = [7; 32];
        let signed = [b"praxis-relay/2/device".as_slice(), &hash, &public].concat();
        let ec_sig = ec.sign(&SystemRandom::new(), &signed).unwrap();
        let mut pq_sig = vec![0; ML_DSA_65_SIGNING.signature_len()];
        pq.sign(&signed, &mut pq_sig).unwrap();
        let signature = [ec_sig.as_ref(), &pq_sig].concat();
        let mut proof = Proof {
            key: B64.encode(public),
            signature: B64.encode(&signature),
            invite: None,
            padding: true,
        };
        assert!(verify_device(&proof, &hash).is_ok());
        assert!(verify_device(&proof, &[8; 32]).is_err());
        for offset in [0, 64] {
            let mut changed = signature.clone();
            changed[offset] ^= 1;
            proof.signature = B64.encode(changed);
            assert!(verify_device(&proof, &hash).is_err());
        }
    }
}

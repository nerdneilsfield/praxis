//! One authenticated request and reply per connection. No application data
//! in the replayable first IK message. Pin the receiver before sending text.
use super::*;
use snow::TransportState;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
const FRAME: usize = 65535;
const CHUNK: usize = 60000;
pub(super) const LIMIT: usize = 16 * 1024 * 1024;

pub(super) fn builder() -> Result<snow::Builder<'static>> {
    Ok(
        snow::Builder::new("Noise_IK_25519_ChaChaPoly_SHA256".parse()?)
            .prologue(b"praxis/bot-delivery/2")?,
    )
}
async fn write(stream: &mut TcpStream, data: &[u8]) -> Result<()> {
    stream.write_u16(data.len().try_into()?).await?;
    stream.write_all(data).await?;
    Ok(())
}
async fn read(stream: &mut TcpStream) -> Result<Vec<u8>> {
    let mut data = vec![0; stream.read_u16().await? as usize];
    stream.read_exact(&mut data).await?;
    Ok(data)
}
async fn send(stream: &mut TcpStream, keys: &mut TransportState, data: &[u8]) -> Result<()> {
    if data.len() > LIMIT {
        return Err("oversized delivery".into());
    }
    let mut buf = vec![0; FRAME];
    for part in data.chunks(CHUNK).chain(std::iter::once(&[][..])) {
        let len = keys.write_message(part, &mut buf)?;
        write(stream, &buf[..len]).await?;
    }
    Ok(())
}
async fn receive(stream: &mut TcpStream, keys: &mut TransportState) -> Result<Vec<u8>> {
    let mut buf = vec![0; FRAME];
    let mut data = Vec::new();
    loop {
        let msg = read(stream).await?;
        let n = keys.read_message(&msg, &mut buf)?;
        if n == 0 {
            return Ok(data);
        }
        if data.len() + n > LIMIT {
            return Err("oversized delivery".into());
        }
        data.extend_from_slice(&buf[..n]);
    }
}

pub(super) async fn exchange(
    address: &str,
    private: &[u8],
    target: &str,
    r: &store::Request,
) -> Result<Value> {
    let mut stream = TcpStream::connect(address).await?;
    let peer = B64.decode(target)?;
    let mut hs = builder()?
        .local_private_key(private)?
        .remote_public_key(&peer)?
        .build_initiator()?;
    let mut buf = [0; 128];
    let n = hs.write_message(&[], &mut buf)?;
    write(&mut stream, &buf[..n]).await?;
    hs.read_message(&read(&mut stream).await?, &mut buf)?;
    let mut keys = hs.into_transport_mode()?;
    send(&mut stream, &mut keys, &serde_json::to_vec(r)?).await?;
    Ok(serde_json::from_slice(
        &receive(&mut stream, &mut keys).await?,
    )?)
}

fn encode_reply(mut reply: Value) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(&reply)?;
    if bytes.len() <= LIMIT {
        return Ok(bytes);
    }
    if let Some(notes) = reply.get_mut("reviews") {
        *notes = json!([]);
        reply["reviews_truncated"] = json!(true);
    }
    let item = if reply["delivery"].is_object() {
        &mut reply["delivery"]
    } else {
        &mut reply
    };
    if let Some(text) = item["result"].as_str() {
        let size = text.len();
        item["result"] = json!(text.chars().take(4096).collect::<String>());
        item["result_bytes"] = json!(size);
        item["result_truncated"] = json!(true);
    }
    Ok(serde_json::to_vec(&reply)?)
}

pub(super) async fn handle(mut stream: TcpStream, svc: Service, private: &[u8]) -> Result<()> {
    let mut hs = builder()?.local_private_key(private)?.build_responder()?;
    let mut buf = [0; 128];
    hs.read_message(&read(&mut stream).await?, &mut buf)?;
    let n = hs.write_message(&[], &mut buf)?;
    write(&mut stream, &buf[..n]).await?;
    let mut keys = hs.into_transport_mode()?;
    let key = B64.encode(keys.get_remote_static().ok_or("missing peer")?);
    let r: store::Request = serde_json::from_slice(&receive(&mut stream, &mut keys).await?)?;
    let reply = tokio::task::spawn_blocking(move || {
        answer(&svc, &key, &r).unwrap_or_else(|e| {
            if e.to_string() == "denied" {
                json!({"status":"denied"})
            } else {
                json!({"status":"unavailable"})
            }
        })
    })
    .await?;
    let bytes = encode_reply(reply)?;
    send(&mut stream, &mut keys, &bytes).await
}
pub(super) fn answer(svc: &Service, key: &str, r: &store::Request) -> Result<Value> {
    let mut db = history::open_state(&svc.state)?;
    let tx = db.transaction()?;
    let receipt = store::lookup(&tx, key, r)?;
    tx.commit()?;
    drop(db);
    if r.text.is_none() || receipt["status"] != "missing" {
        return Ok(receipt);
    }
    match r.op.as_str() {
        "send" | "followup" => queue::receive_delivery(svc, key, r),
        _ => control::answer(svc, key, r),
    }
}

#[test]
fn oversized_result_keeps_terminal_receipt() -> Result<()> {
    let bytes = encode_reply(json!({"status":"finished","seq":3,"result":"\n".repeat(LIMIT/2)}))?;
    assert!(bytes.len() < LIMIT);
    let receipt: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(receipt["status"], "finished");
    assert_eq!(receipt["result_truncated"], true);
    assert_eq!(receipt["result_bytes"], LIMIT / 2);
    Ok(())
}

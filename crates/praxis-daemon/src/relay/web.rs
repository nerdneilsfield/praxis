//! Run the Web gateway in process, reachable only over an authenticated owner channel.
use crate::{
    rpc::client::RpcTarget,
    web_ui::{
        self, AppState,
        auth::{AuthConfig, AuthManager},
        ports::LocalPortForwards,
        upstream::Upstream,
    },
};
use axum::{Router, body::Body, extract::ConnectInfo, http::Request};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{net::SocketAddr, path::Path, sync::Arc};
use tokio::sync::{mpsc, watch};
use tower::ServiceExt;

pub(super) struct Gateway {
    router: Router,
    _shutdown: watch::Sender<bool>,
}

impl Gateway {
    pub fn new(state: &Path, config: Option<&Path>) -> Self {
        let (shutdown_tx, shutdown) = watch::channel(false);
        let (auth, _, _) = AuthManager::new(AuthConfig {
            port: 0,
            token: None,
            no_auth: true,
            trusted_proxies: vec![],
            trusted_clients: vec![],
            allowed_origins: vec![],
        });
        let router = web_ui::build_router(Arc::new(AppState {
            auth: Arc::new(auth),
            upstream: Arc::new(Upstream::new(RpcTarget::Local {
                state_dir: state.into(),
                config: config.map(Path::to_owned),
            })),
            allow_daemon_stop: true,
            default_workspace: None,
            remote_host: None,
            local_url: String::new(),
            local_ports: Arc::new(LocalPortForwards::new()),
            shutdown,
        }));
        Self {
            router,
            _shutdown: shutdown_tx,
        }
    }
}

// State is owned by one authenticated bridge. Dropping it aborts all HTTP work.
#[derive(Default)]
pub(super) struct Requests {
    tasks: tokio::task::JoinSet<()>,
    bodies: std::collections::HashMap<String, mpsc::Sender<Value>>,
}

impl Requests {
    pub async fn handle(
        &mut self,
        web: &Gateway,
        http: Value,
        replies: &mpsc::Sender<String>,
        device: &str,
    ) -> crate::Result<()> {
        let id = http["id"].as_str().ok_or("missing HTTP request id")?;
        if http["cancel"] == true {
            self.bodies.remove(id);
            return Ok(());
        }
        if http.get("method").is_none() {
            if let Some(sender) = self.bodies.get(id) {
                let _ = sender.send(http).await;
            }
            return Ok(());
        }
        while self.tasks.try_join_next().is_some() {}
        self.bodies.retain(|_, sender| !sender.is_closed());
        let (sender, mut chunks) = mpsc::channel(1);
        self.bodies.insert(id.to_owned(), sender);
        let router = web.router.clone();
        let device = device.to_owned();
        let replies = replies.clone();
        self.tasks.spawn(async move {
            let id = &http["id"];
            let result = async {
                let Some(body) = read_body(&http, &mut chunks, &replies).await? else {
                    return Ok(());
                };
                tokio::select! {
                    biased;
                    _ = chunks.recv() => Ok(()),
                    result = forward(router, &http, body, &replies, &device) => result,
                }
            }
            .await;
            if let Err(error) = result {
                let _ = replies
                    .send(json!({"http":id, "error":error.to_string()}).to_string())
                    .await;
            }
        });
        Ok(())
    }
}

const MAX_BODY: usize = 16 * 1024 * 1024;

// Only dispatch a complete request. A cancelled upload must never become a short write.
async fn read_body(
    http: &Value,
    chunks: &mut mpsc::Receiver<Value>,
    replies: &mpsc::Sender<String>,
) -> Result<Option<Vec<u8>>, Box<dyn std::error::Error + Send + Sync>> {
    let mut body = Vec::new();
    let mut frame = http;
    let mut next;
    loop {
        STANDARD.decode_vec(frame["body"].as_str().unwrap_or_default(), &mut body)?;
        if body.len() > MAX_BODY {
            return Err("HTTP request exceeds 16 MiB".into());
        }
        if frame["more"] != true {
            return Ok(Some(body));
        }
        replies
            .send(json!({"http":http["id"],"ack":body.len()}).to_string())
            .await?;
        let Some(chunk) = chunks.recv().await else {
            return Ok(None);
        };
        next = chunk;
        frame = &next;
    }
}

async fn forward(
    router: Router,
    http: &Value,
    body: Vec<u8>,
    replies: &mpsc::Sender<String>,
    device: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let id = &http["id"];
    let mut request = Request::builder()
        .method(http["method"].as_str().unwrap_or_default())
        .uri(http["path"].as_str().unwrap_or_default())
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 0))));
    for (name, value) in http["headers"].as_object().into_iter().flatten() {
        request = request.header(name, value.as_str().unwrap_or_default());
    }
    let request = request.body(Body::from(body))?;
    let method = request.method().clone();
    let (parts, body) = router.oneshot(request).await?.into_parts();
    tracing::info!(target: "praxis::audit", device, %method, status = parts.status.as_u16(), "owner HTTP response");
    let headers: serde_json::Map<_, _> = parts
        .headers
        .iter()
        .filter_map(|(name, value)| Some((name.to_string(), json!(value.to_str().ok()?))))
        .collect();
    replies
        .send(json!({"http":id,"status":parts.status.as_u16(),"headers":headers}).to_string())
        .await?;
    let mut stream = body.into_data_stream();
    while let Some(bytes) = stream.next().await {
        // Four 60,000-byte records fit in one upload, including JSON and base64.
        for chunk in bytes?.chunks(175 * 1024) {
            replies
                .send(json!({"http":id,"chunk":STANDARD.encode(chunk)}).to_string())
                .await?;
        }
    }
    replies
        .send(json!({"http":id,"done":true}).to_string())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn quota_counts_decoded_bytes_and_interrupted_bodies_are_discarded() {
        let part = STANDARD.encode(vec![42; 1024 * 1024]);
        let head = json!({"id":"a", "body":part, "more":true});
        for tail in [Some(""), Some("Kg=="), None] {
            let (tx, mut chunks) = mpsc::channel(1);
            let (replies, mut rx) = mpsc::channel::<String>(1);
            let upload = async {
                for n in 1..=16 {
                    let ack: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
                    assert_eq!(ack["ack"], n * 1024 * 1024);
                    if n < 16 {
                        tx.send(head.clone()).await.unwrap();
                    }
                }
                if let Some(body) = tail {
                    tx.send(json!({"body":body})).await.unwrap();
                }
                drop(tx);
            };
            let (_, result) = tokio::join!(upload, read_body(&head, &mut chunks, &replies));
            match tail {
                Some("") => assert_eq!(result.unwrap().unwrap().len(), MAX_BODY),
                Some(_) => assert_eq!(
                    result.unwrap_err().to_string(),
                    "HTTP request exceeds 16 MiB"
                ),
                None => assert!(result.unwrap().is_none()),
            }
        }
    }
}

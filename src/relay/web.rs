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

    pub fn request(
        &self,
        http: Value,
        replies: mpsc::Sender<String>,
    ) -> impl Future<Output = ()> + use<> {
        let router = self.router.clone();
        async move {
            let id = &http["id"];
            if let Err(error) = forward(router, &http, &replies).await {
                let _ = replies
                    .send(json!({"http":id, "error":error.to_string()}).to_string())
                    .await;
            }
        }
    }
}

async fn forward(
    router: Router,
    http: &Value,
    replies: &mpsc::Sender<String>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let id = &http["id"];
    let mut request = Request::builder()
        .method(http["method"].as_str().unwrap_or_default())
        .uri(http["path"].as_str().unwrap_or_default())
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 0))));
    for (name, value) in http["headers"].as_object().into_iter().flatten() {
        request = request.header(name, value.as_str().unwrap_or_default());
    }
    let request = request.body(Body::from(
        STANDARD.decode(http["body"].as_str().unwrap_or_default())?,
    ))?;
    let (parts, body) = router.oneshot(request).await?.into_parts();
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
        for chunk in bytes?.chunks(192 * 1024) {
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

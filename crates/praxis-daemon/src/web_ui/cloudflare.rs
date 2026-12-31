//! Pass HTTP and WebSocket handshakes through the same authenticated Web router.
use crate::Result;
use axum::{
    Router,
    extract::ConnectInfo,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware,
};
use libcfd::{
    AxumOrigin, Body, EdgeConnector, EdgeOptions, Origin, StreamOrigin, Tunnel,
    WebSocketConnection, WebSocketResponder,
};
use std::{net::SocketAddr, path::PathBuf, sync::Arc};
use tokio_util::compat::TokioAsyncReadCompatExt;

fn https(headers: &mut HeaderMap) {
    headers.remove("x-forwarded-host");
    headers.remove("x-forwarded-for");
    headers.remove("forwarded");
    headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
}

pub(super) async fn run(
    quick: bool,
    token: Option<PathBuf>,
    mut addr: SocketAddr,
    router: Router,
) -> Result<()> {
    if !quick && token.is_none() {
        return std::future::pending().await;
    }
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let tunnel = if let Some(path) = token {
        Tunnel::named(libcfd::NamedTunnel::from_token(
            std::fs::read_to_string(path)?.trim(),
        )?)
    } else {
        let tunnel = libcfd::create_quick_tunnel(&Default::default()).await?;
        eprintln!("Public Praxis Web: {}", tunnel.url());
        Tunnel::quick(tunnel)
    };
    if addr.ip().is_unspecified() {
        addr.set_ip(if addr.is_ipv4() {
            std::net::Ipv4Addr::LOCALHOST.into()
        } else {
            std::net::Ipv6Addr::LOCALHOST.into()
        });
    }
    let router = router.layer(middleware::from_fn(
        move |mut req: axum::extract::Request, next: middleware::Next| async move {
            req.extensions_mut().insert(ConnectInfo(addr));
            https(req.headers_mut());
            next.run(req).await
        },
    ));
    let ws = WebSocket {
        client: reqwest::Client::builder()
            .http1_only()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?,
        addr,
    };
    let origin = Origin::http(AxumOrigin::new(router)).with_websocket(ws);
    let edge = EdgeConnector::new(EdgeOptions {
        on_remote_configuration: Some(Arc::new(|config| {
            for hostname in config.hostnames {
                eprintln!("Public Praxis Web: https://{hostname}/");
            }
        })),
        ..Default::default()
    });
    edge.run(tunnel, origin, std::future::pending()).await?;
    Ok(())
}

// Axum needs a real HTTP upgrade to install its WebSocket handler. Forward
// the handshake to this process's existing listener, then splice the raw streams.
struct WebSocket {
    client: reqwest::Client,
    addr: SocketAddr,
}
impl StreamOrigin<WebSocketResponder> for WebSocket {
    fn connect(&self, req: libcfd::Request, respond: WebSocketResponder) {
        if req.uri.path() != "/ws" {
            return respond.fail("unknown WebSocket path");
        }
        let mut headers = req.headers;
        https(&mut headers);
        headers.remove(header::CONTENT_LENGTH);
        headers.remove(header::TRANSFER_ENCODING);
        headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        let request = self
            .client
            .get(format!("http://{}/ws", self.addr))
            .headers(headers);
        tokio::spawn(async move {
            let response = match request.send().await {
                Ok(response) if response.status() == StatusCode::SWITCHING_PROTOCOLS => response,
                Ok(response) => return respond.fail(response.status().to_string()),
                Err(error) => return respond.fail(error.to_string()),
            };
            let headers = response.headers().clone();
            match response.upgrade().await {
                Ok(stream) => respond.upgrade(WebSocketConnection {
                    response: libcfd::Response::new(
                        StatusCode::SWITCHING_PROTOCOLS,
                        headers,
                        Body::empty(),
                    ),
                    origin: libcfd::Stream::from_io(stream.compat()),
                }),
                Err(error) => respond.fail(error.to_string()),
            }
        });
    }
}

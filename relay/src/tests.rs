use super::*;
use axum::{
    body::{BodyDataStream, to_bytes},
    http::Request,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn call(app: &Router, request: Request<Body>) -> Response {
    app.clone().oneshot(request).await.unwrap()
}

async fn json_response(response: Response) -> Value {
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_slice(&to_bytes(response.into_body(), 1024).await.unwrap()).unwrap()
}

async fn get_stream(app: &Router, path: &str, auth: &str) -> BodyDataStream {
    let request = Request::get(path)
        .header(header::AUTHORIZATION, format!("Bearer {auth}"))
        .body(Body::empty())
        .unwrap();
    let response = call(app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    response.into_body().into_data_stream()
}

async fn upload(app: &Router, ticket: &str, seq: u64, data: Vec<u8>) -> StatusCode {
    let request = Request::post("/v1/up")
        .header(header::AUTHORIZATION, format!("Bearer {ticket}"))
        .header(SEQUENCE, seq)
        .body(Body::from(data))
        .unwrap();
    call(app, request).await.status()
}

#[tokio::test]
async fn registration_survives_restart_and_tickets_forward_ordered_binary_batches() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config {
        public_bind: None,
        public_path: None,
        bind: "127.0.0.1:0".parse().unwrap(),
        state_dir: dir.path().into(),
        max_routes: Some(1),
        max_connections: Some(1),
        app_origins: vec![
            "http://127.0.0.1:39100".into(),
            "https://other.example:8443".into(),
        ],
    };
    let (app, _) = routers(&config, Some("registration".into())).unwrap();
    for origin in &config.app_origins {
        let preflight = Request::builder()
            .method(Method::OPTIONS)
            .uri("/v1/open")
            .header(header::ORIGIN, origin)
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .body(Body::empty())
            .unwrap();
        let response = call(&app, preflight).await;
        assert_eq!(
            response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            origin.as_str()
        );
    }
    let foreign = Request::post("/v1/open")
        .header(header::ORIGIN, "https://other.example")
        .body(Body::empty())
        .unwrap();
    assert_eq!(call(&app, foreign).await.status(), StatusCode::NOT_FOUND);
    let unauthorized = Request::post("/v1/register").body(Body::empty()).unwrap();
    assert_eq!(
        call(&app, unauthorized).await.status(),
        StatusCode::NOT_FOUND
    );
    let register = Request::post("/v1/register")
        .header(header::AUTHORIZATION, "Bearer registration")
        .body(Body::empty())
        .unwrap();
    let registration = json_response(call(&app, register).await).await;
    drop(app);

    config.public_bind = Some("127.0.0.1:0".parse().unwrap());
    let (app, public) = routers(&config, None).unwrap();
    let register = Request::post("/v1/register").body(Body::empty()).unwrap();
    assert_eq!(call(&app, register).await.status(), StatusCode::NOT_FOUND);
    let request = Request::post("/v1/register").body(Body::empty()).unwrap();
    assert_eq!(call(&public, request).await.status(), StatusCode::NOT_FOUND);
    let bad = Request::post("/v1/open")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let error = call(&public, bad).await;
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        error.headers()[header::CACHE_CONTROL],
        "no-store, no-transform"
    );
    assert!(to_bytes(error.into_body(), 0).await.unwrap().is_empty());
    let secret = registration["secret"].as_str().unwrap();
    let invalid = Request::get("/v1/control")
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", registration["route"].as_str().unwrap()),
        )
        .body(Body::empty())
        .unwrap();
    assert_eq!(call(&app, invalid).await.status(), StatusCode::NOT_FOUND);
    let private = Request::get("/v1/control")
        .header(header::AUTHORIZATION, format!("Bearer {secret}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(call(&public, private).await.status(), StatusCode::NOT_FOUND);
    let mut control = get_stream(&app, "/v1/control", secret).await;
    let open = Request::post("/v1/open")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"route": registration["route"]}).to_string(),
        ))
        .unwrap();
    let browser = json_response(call(&public, open).await).await;
    let notice = control.next().await.unwrap().unwrap();
    assert!(notice.ends_with(b"\n"));
    let connector: Value = serde_json::from_slice(&notice).unwrap();
    assert_eq!(browser["id"], connector["id"]);
    let a = browser["ticket"].as_str().unwrap();
    let b = connector["ticket"].as_str().unwrap();
    assert_ne!(a, b);
    assert_eq!(upload(&public, b, 0, vec![1]).await, StatusCode::NOT_FOUND);
    let wrong = Request::get("/v1/down")
        .header(header::AUTHORIZATION, format!("Bearer {a}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(call(&app, wrong).await.status(), StatusCode::NOT_FOUND);

    assert_eq!(
        upload(&public, a, 0, vec![0; MAX_BATCH + 1]).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        upload(&public, a, 0, vec![0xff, 0, 10]).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(upload(&public, a, 0, vec![9]).await, StatusCode::CONFLICT);
    assert_eq!(upload(&public, a, 1, vec![8]).await, StatusCode::NO_CONTENT);
    assert_eq!(upload(&app, b, 0, vec![7]).await, StatusCode::NO_CONTENT);
    let mut first = get_stream(&public, "/v1/down", a).await;
    let mut second = get_stream(&app, "/v1/down", b).await;
    assert_eq!(
        second.next().await.unwrap().unwrap().as_ref(),
        &[0xff, 0, 10]
    );
    assert_eq!(second.next().await.unwrap().unwrap().as_ref(), &[8]);
    assert_eq!(first.next().await.unwrap().unwrap().as_ref(), &[7]);
    drop(first);
    assert!(second.next().await.is_none());
    assert_eq!(upload(&app, b, 1, vec![1]).await, StatusCode::NOT_FOUND);
}

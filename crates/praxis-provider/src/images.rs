//! One explicit, non-streaming image request. Never retry a billable POST.
use crate::{Result, runtime_model_url};
use base64::{Engine, engine::general_purpose::STANDARD};
use praxis_config::config::{ImageApi, ModelCatalog, RuntimeModel};
use reqwest::{Client, RequestBuilder, multipart, redirect::Policy};
use serde_json::{Value, json};
use std::{net::IpAddr, time::Duration};
use url::Url;

const MAX_BYTES: usize = 24 * 1024 * 1024;

fn client() -> reqwest::ClientBuilder {
    Client::builder()
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(180))
}

fn authorize(mut req: RequestBuilder, rt: &RuntimeModel, google: bool) -> RequestBuilder {
    for (name, value) in &rt.headers {
        req = req.header(name, value);
    }
    if let Some(key) = &rt.api_key
        && !rt.headers.keys().any(|k| {
            k.eq_ignore_ascii_case("authorization") || k.eq_ignore_ascii_case("x-goog-api-key")
        })
    {
        return if google {
            req.header("x-goog-api-key", key)
        } else {
            req.bearer_auth(key)
        };
    }
    req
}

async fn read(req: RequestBuilder, limit: usize) -> Result<Vec<u8>> {
    let mut response = req.send().await.map_err(reqwest::Error::without_url)?;
    if !response.status().is_success() {
        return Err(format!("image API HTTP {}", response.status()).into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        if bytes.len() + chunk.len() > limit {
            return Err("image response too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub async fn list_models(catalog: &ModelCatalog) -> Result<Vec<String>> {
    let mut models = catalog.images.models.keys().cloned().collect::<Vec<_>>();
    for provider in &catalog.images.magpie {
        models.extend(magpie_models(catalog, provider).await?);
    }
    models.sort();
    models.dedup();
    Ok(models)
}

pub async fn magpie_models(catalog: &ModelCatalog, provider: &str) -> Result<Vec<String>> {
    let rt = catalog.image_runtime(provider, "")?;
    let (_, base) = runtime_model_url(&rt)?;
    let url = format!("{}/models?kind=image", base.as_str().trim_end_matches('/'));
    let req = client().build()?.get(url).timeout(Duration::from_secs(10));
    let body: Value =
        serde_json::from_slice(&read(authorize(req, &rt, false), 4 * 1024 * 1024).await?)?;
    Ok(body["data"]
        .as_array()
        .ok_or("invalid Magpie image catalog")?
        .iter()
        .filter(|row| row["kind"] == "image")
        .filter_map(|row| row["id"].as_str().filter(|id| !id.is_empty()))
        .map(|id| format!("{provider}/{id}"))
        .collect())
}

pub struct Reference {
    pub mime: String,
    pub bytes: Vec<u8>,
}

fn request(
    http: &Client,
    rt: &RuntimeModel,
    api: ImageApi,
    prompt: &str,
    image: Option<Reference>,
) -> Result<RequestBuilder> {
    use ImageApi::*;
    let (model, url) = runtime_model_url(rt)?;
    let base = url.as_str().trim_end_matches('/');
    let data_url =
        |img: &Reference| format!("data:{};base64,{}", img.mime, STANDARD.encode(&img.bytes));
    let req = match api {
        OpenaiImages if image.is_some() => {
            let img = image.unwrap();
            let file = multipart::Part::bytes(img.bytes)
                .file_name(format!("image.{}", img.mime.trim_start_matches("image/")))
                .mime_str(&img.mime)?;
            http.post(format!("{base}/images/edits")).multipart(
                multipart::Form::new()
                    .text("model", model)
                    .text("prompt", prompt.to_owned())
                    .part("image", file),
            )
        }
        OpenaiImages | XaiImages => {
            let mut body = json!({"model":model,"prompt":prompt,"n":1});
            if api == XaiImages {
                body["response_format"] = "b64_json".into();
            }
            let endpoint = if let Some(img) = image {
                body["image"] = json!({"type":"image_url","url":data_url(&img)});
                "edits"
            } else {
                "generations"
            };
            http.post(format!("{base}/images/{endpoint}")).json(&body)
        }
        OpenaiResponses => {
            let mut input = vec![json!({"type":"input_text","text":prompt})];
            if let Some(img) = image {
                input.push(json!({"type":"input_image","image_url":data_url(&img)}));
            }
            http.post(format!("{base}/responses")).json(&json!({"model":model,"store":false,"input":[{"role":"user","content":input}],"tools":[{"type":"image_generation"}],"tool_choice":{"type":"image_generation"}}))
        }
        GoogleGenerativeAi => {
            let mut parts = vec![json!({"text":prompt})];
            if let Some(img) = image {
                parts.push(
                    json!({"inlineData":{"mimeType":img.mime,"data":STANDARD.encode(img.bytes)}}),
                );
            }
            let mut endpoint = url;
            endpoint
                .path_segments_mut()
                .unwrap()
                .pop_if_empty()
                .push("models")
                .push(&format!("{model}:generateContent"));
            http.post(endpoint).json(&json!({"contents":[{"role":"user","parts":parts}],"generationConfig":{"responseModalities":["TEXT","IMAGE"]}}))
        }
        GoogleInteractions => {
            let mut input = vec![json!({"type":"text","text":prompt})];
            if let Some(img) = image {
                input.push(
                    json!({"type":"image","mime_type":img.mime,"data":STANDARD.encode(img.bytes)}),
                );
            }
            http.post(format!("{base}/interactions"))
                .header("Api-Revision", "2026-05-20")
                .json(&json!({"model": model,"input":input,"store":false}))
        }
    };
    Ok(authorize(
        req,
        rt,
        matches!(api, GoogleGenerativeAi | GoogleInteractions),
    ))
}

pub(crate) fn response_image(item: &Value) -> Option<&str> {
    (item["type"] == "image_generation_call")
        .then(|| item["result"].as_str())
        .flatten()
}

fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => {
            !v.is_private()
                && !v.is_link_local()
                && !v.is_loopback()
                && !v.is_documentation()
                && !matches!(
                    v.octets(),
                    [0 | 224..=255, ..] | [100, 64..=127, ..] | [198, 18..=19, ..] | [192, 0, 0, _]
                )
        }
        IpAddr::V6(v) => {
            matches!(v.segments(), [0x2000..=0x3fff, ..])
                && !matches!(v.segments(), [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..])
        }
    }
}

// A returned URL is untrusted. Pin a public DNS answer, with no proxy, redirects or API headers.
async fn download(raw: &str) -> Result<Vec<u8>> {
    let url = Url::parse(raw)?;
    let host = url
        .domain()
        .ok_or("image download requires a public domain")?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("image download requires HTTPS on port 443".into());
    }
    let addr = tokio::net::lookup_host((host, 443))
        .await?
        .find(|a| public(a.ip()))
        .ok_or("private image address refused")?;
    read(
        client().no_proxy().resolve(host, addr).build()?.get(url),
        MAX_BYTES,
    )
    .await
}

fn items(value: &Value) -> impl DoubleEndedIterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub async fn output(api: ImageApi, body: &Value) -> Result<Vec<u8>> {
    use ImageApi::*;
    let candidate = &body["candidates"][0];
    let parts = &candidate["content"]["parts"];
    if body["promptFeedback"]["blockReason"].is_string()
        || matches!(
            candidate["finishReason"].as_str(),
            Some("SAFETY" | "IMAGE_SAFETY" | "PROHIBITED_CONTENT" | "IMAGE_PROHIBITED_CONTENT")
        )
        || body["status"] == "failed"
        || items(&body["output"])
            .flat_map(|o| items(&o["content"]))
            .any(|c| c["type"] == "refusal")
    {
        return Err("image request blocked or refused".into());
    }
    let data = match api {
        OpenaiImages | XaiImages => {
            let first = &body["data"][0];
            if let Some(data) = first["b64_json"].as_str() {
                Some(data)
            } else if let Some(url) = first["url"].as_str() {
                return download(url).await;
            } else {
                None
            }
        }
        OpenaiResponses => items(&body["output"]).find_map(response_image),
        GoogleGenerativeAi => items(parts)
            .filter(|p| p["thought"] != true)
            .find_map(|p| p["inlineData"]["data"].as_str()),
        GoogleInteractions => items(&body["steps"])
            .rev()
            .filter(|step| step["type"] == "model_output")
            .flat_map(|step| items(&step["content"]).rev())
            .filter(|p| p["type"] == "image")
            .find_map(|p| p["data"].as_str()),
    };
    let Some(data) = data.filter(|s| !s.is_empty()) else {
        if items(parts)
            .chain(items(&body["steps"]).flat_map(|s| items(&s["content"])))
            .any(|p| p["text"].is_string())
        {
            return Err("image model returned only text".into());
        }
        return Err("image model returned no final image".into());
    };
    let bytes = STANDARD.decode(data)?;
    if bytes.len() > MAX_BYTES {
        return Err("image exceeds 24 MiB".into());
    }
    Ok(bytes)
}

pub async fn generate(
    catalog: &ModelCatalog,
    key: &str,
    prompt: &str,
    image: Option<Reference>,
) -> Result<(ImageApi, Value)> {
    if prompt.trim().is_empty() {
        return Err("empty image prompt".into());
    }
    let (provider, id) = key
        .split_once('/')
        .filter(|(_, id)| !id.is_empty())
        .ok_or("expected provider/model")?;
    let api = if let Some(api) = catalog.images.models.get(key) {
        *api
    } else if catalog.images.magpie.iter().any(|p| p == provider)
        && magpie_models(catalog, provider)
            .await?
            .iter()
            .any(|k| k == key)
    {
        ImageApi::OpenaiImages
    } else {
        return Err("image model not configured or absent from Magpie image catalog".into());
    };
    let rt = catalog.image_runtime(provider, id)?;
    let req = request(&client().build()?, &rt, api, prompt, image)?;
    let body = serde_json::from_slice(&read(req, MAX_BYTES * 4 / 3 + 1024 * 1024).await?)?;
    Ok((api, body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ImageApi::*;

    #[tokio::test]
    async fn image_routes_use_distinct_bodies_and_final_images() {
        let http = client().build().unwrap();
        let rt = RuntimeModel {
            id: "model".into(),
            key: "demo/model".into(),
            base_url: Some("https://example.invalid/v1".into()),
            api_key: Some("fake".into()),
            api: Default::default(),
            fast: false,
            max_tokens: 0,
            headers: Default::default(),
            auth: None,
            pricing: None,
        };
        for (api, endpoint, pointer, expected) in [
            (OpenaiImages, "images/generations", "/n", json!(1)),
            (
                XaiImages,
                "images/generations",
                "/response_format",
                json!("b64_json"),
            ),
            (
                OpenaiResponses,
                "responses",
                "/tools/0/type",
                json!("image_generation"),
            ),
            (
                GoogleGenerativeAi,
                "models/model:generateContent",
                "/contents/0/parts/0/text",
                json!("draw"),
            ),
            (
                GoogleInteractions,
                "interactions",
                "/input/0/text",
                json!("draw"),
            ),
        ] {
            let req = request(&http, &rt, api, "draw", None)
                .unwrap()
                .build()
                .unwrap();
            assert_eq!(req.url().path(), format!("/v1/{endpoint}"));
            let body: Value =
                serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
            assert_eq!(body.pointer(pointer), Some(&expected));
        }
        for api in [OpenaiImages, XaiImages] {
            let img = Reference {
                mime: "image/png".into(),
                bytes: vec![1],
            };
            let edit = request(&http, &rt, api, "edit", Some(img))
                .unwrap()
                .build()
                .unwrap();
            assert_eq!(edit.url().path(), "/v1/images/edits");
            if api == OpenaiImages {
                assert!(
                    edit.headers()["content-type"]
                        .to_str()
                        .unwrap()
                        .starts_with("multipart/form-data")
                );
            } else {
                assert!(
                    std::str::from_utf8(edit.body().unwrap().as_bytes().unwrap())
                        .unwrap()
                        .contains("data:image/png;base64,AQ==")
                );
            }
        }
        let parts = json!({"candidates":[{"content":{"parts":[{"thought":true,"inlineData":{"data":"AA=="}},{"inlineData":{"data":"AQ=="}}]}}]});
        assert_eq!(output(GoogleGenerativeAi, &parts).await.unwrap(), [1]);
        let steps = json!({"steps":[{"type":"thought","content":[{"type":"image","data":"AA=="}]},{"type":"model_output","content":[{"type":"image","data":"AQ=="}]}]});
        assert_eq!(output(GoogleInteractions, &steps).await.unwrap(), [1]);
        assert!(
            output(
                GoogleGenerativeAi,
                &json!({"promptFeedback":{"blockReason":"SAFETY"}})
            )
            .await
            .is_err()
        );
        assert!(output(OpenaiImages, &json!({"data":[]})).await.is_err());
        assert!(
            output(
                XaiImages,
                &json!({"data":[{"url":"https://127.0.0.1/private"}]})
            )
            .await
            .is_err()
        );
    }
}

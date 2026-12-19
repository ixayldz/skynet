//! Live model lists (`[vendor] list_models = true`, `docs/04-MODEL-ADAPTERS.md` §1a), with each
//! API's own authentication: Bearer for OpenAI-compatible servers, `x-api-key` +
//! `anthropic-version` for Anthropic, `x-goog-api-key` for Gemini.

use std::time::Duration;

use serde_json::Value;
use skynet_core::model::ModelError;

use crate::anthropic::ANTHROPIC_VERSION;
use crate::catalog::AdapterKind;
use crate::transport::{http_client, http_error, network_error};

const PAGES: usize = 10;

/// Model ids offered by the vendor at `base_url` (sorted, `models/` prefixes removed).
///
/// # Errors
/// [`ModelError`] on network, auth or format errors (key values are never included).
pub async fn list_vendor_models(
    kind: AdapterKind,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<String>, ModelError> {
    let base = base_url.trim_end_matches('/');
    let key = api_key.filter(|key| !key.is_empty());
    let mut ids = match kind {
        AdapterKind::OpenaiCompatible | AdapterKind::OpenaiResponses => {
            return crate::openai_compat::list_models(base, key).await;
        }
        AdapterKind::Anthropic => anthropic(base, key).await?,
        AdapterKind::Gemini => gemini(base, key).await?,
    };
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// Percent-encodes a query value.
fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn get(request: reqwest::RequestBuilder) -> Result<Value, ModelError> {
    let response = request
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|err| network_error(&err))?;
    if !response.status().is_success() {
        return Err(http_error(response).await);
    }
    response
        .json()
        .await
        .map_err(|err| ModelError::other(&format!("unexpected model list answer: {err}")))
}

async fn anthropic(base: &str, key: Option<&str>) -> Result<Vec<String>, ModelError> {
    let client = http_client()?;
    let mut ids = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..PAGES {
        let url = match &after {
            Some(after) => format!("{base}/models?limit=1000&after_id={}", encode(after)),
            None => format!("{base}/models?limit=1000"),
        };
        let mut request = client
            .get(url)
            .header("anthropic-version", ANTHROPIC_VERSION);
        if let Some(key) = key {
            request = request.header("x-api-key", key);
        }
        let page = get(request).await?;
        for model in page
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = model.get("id").and_then(Value::as_str) {
                ids.push(id.to_owned());
            }
        }
        after = page
            .get("has_more")
            .and_then(Value::as_bool)
            .filter(|more| *more)
            .and_then(|_| {
                page.get("last_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        if after.is_none() {
            break;
        }
    }
    Ok(ids)
}

async fn gemini(base: &str, key: Option<&str>) -> Result<Vec<String>, ModelError> {
    let client = http_client()?;
    let mut ids = Vec::new();
    let mut token: Option<String> = None;
    for _ in 0..PAGES {
        let url = match &token {
            Some(token) => format!("{base}/models?pageSize=1000&pageToken={}", encode(token)),
            None => format!("{base}/models?pageSize=1000"),
        };
        let mut request = client.get(url);
        if let Some(key) = key {
            request = request.header("x-goog-api-key", key);
        }
        let page = get(request).await?;
        for model in page
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(name) = model.get("name").and_then(Value::as_str) {
                ids.push(name.trim_start_matches("models/").to_owned());
            }
        }
        token = page
            .get("nextPageToken")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        if token.is_none() {
            break;
        }
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn anthropic_uses_x_api_key_and_pages() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(header("x-api-key", "sk-ant-test"))
            .and(header("anthropic-version", ANTHROPIC_VERSION))
            .and(query_param("after_id", "claude-b"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"id": "claude-c"}], "has_more": false})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(header("x-api-key", "sk-ant-test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"id": "claude-b"}, {"id": "claude-a"}], "has_more": true, "last_id": "claude-b"
            })))
            .mount(&server)
            .await;
        let ids = list_vendor_models(
            AdapterKind::Anthropic,
            &format!("{}/v1", server.uri()),
            Some("sk-ant-test"),
        )
        .await
        .expect("list");
        assert_eq!(ids, ["claude-a", "claude-b", "claude-c"]);
    }

    #[tokio::test]
    async fn gemini_uses_its_key_header_and_strips_prefixes() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1beta/models"))
            .and(header("x-goog-api-key", "AIza-test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "models": [{"name": "models/gemini-3.5-flash"}, {"name": "models/gemini-3.5-pro"}]
            })))
            .mount(&server)
            .await;
        let ids = list_vendor_models(
            AdapterKind::Gemini,
            &format!("{}/v1beta", server.uri()),
            Some("AIza-test"),
        )
        .await
        .expect("list");
        assert_eq!(ids, ["gemini-3.5-flash", "gemini-3.5-pro"]);
    }

    #[tokio::test]
    async fn a_rejected_key_is_an_auth_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(401).set_body_string("nope"))
            .mount(&server)
            .await;
        let err = list_vendor_models(AdapterKind::Anthropic, &server.uri(), Some("bad"))
            .await
            .expect_err("401");
        assert_eq!(err, ModelError::Auth);
    }
}

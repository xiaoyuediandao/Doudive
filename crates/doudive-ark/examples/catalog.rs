//! Print only model capabilities visible to the configured Beijing Ark key.
//! Do not enumerate endpoints, access user data, or request model activation.
//! A listed model is not proof that an inference request will be accepted.
use anyhow::{ensure, Context, Result};
use doudive_config::{resolve_api_key, DEFAULT_ARK_BASE_URL};
use serde_json::{json, Value};
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<()> {
    let (key, _) = resolve_api_key(None);
    ensure!(!key.expose().is_empty(), "configure an Ark API key first");
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?
        .get(format!("{DEFAULT_ARK_BASE_URL}/models"))
        .bearer_auth(key.expose())
        .send()
        .await?
        .error_for_status()?;
    let body: Value = response.json().await?;
    let models = body["data"]
        .as_array()
        .context("unexpected model list format")?;
    ensure!(
        body["has_more"] != true,
        "model catalog requires pagination"
    );
    for m in models {
        let Some(id) = m["id"].as_str() else {
            anyhow::bail!("missing model id")
        };
        if id.starts_with("ep-") || id.starts_with("bot-") {
            continue;
        }
        println!(
            "{}",
            json!({"id":id,"domain":m["domain"],"name":m["name"],"version":m["version"],
            "api_supported":m["api_supported"],"modalities":m["modalities"],
            "function_calling":m["features"]["tools"]["function_calling"],
            "context_window":m["context_window"],"structured":m["features"]["structured_outputs"],
            "cache":m["features"]["cache"],"effort":m["effort"]})
        );
    }
    Ok(())
}

//! Streaming clients for the Claude Messages API and Gemini, over raw HTTP
//! (there is no official Rust SDK), run on a worker thread. Text arrives on a
//! channel as it is generated.
//!
//! API keys: `ANTHROPIC_API_KEY` / `GEMINI_API_KEY`, else charlotte's
//! Keychain items, else outil's (copied into charlotte's on first use, so
//! macOS asks once).

use crate::config::{Mode, Prompt};
use futures::channel::mpsc::UnboundedSender;
use std::io::{BufRead as _, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug)]
pub enum Event {
    Text(String),
    Done,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Gemini,
}

impl Provider {
    pub fn of(model: &str) -> Self {
        if model.starts_with("gemini") {
            Provider::Gemini
        } else {
            Provider::Claude
        }
    }

    fn account(self) -> &'static str {
        match self {
            Provider::Claude => "anthropic",
            Provider::Gemini => "gemini",
        }
    }

    fn env(self) -> &'static str {
        match self {
            Provider::Claude => "ANTHROPIC_API_KEY",
            Provider::Gemini => "GEMINI_API_KEY",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Provider::Claude => "Claude",
            Provider::Gemini => "Gemini",
        }
    }
}

const OUTIL_SERVICE: &str = "com.rosinality.outil";

/// charlotte's Keychain service; CHARLOTTE_KEYCHAIN_SERVICE overrides it so
/// tests never touch the real items.
fn service() -> String {
    std::env::var("CHARLOTTE_KEYCHAIN_SERVICE").unwrap_or_else(|_| "com.rosinality.charlotte".into())
}

/// Where a provider's key comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    Environment,
    Keychain,
    Missing,
}

/// charlotte's own Keychain item: None when there is none; Some("") when it
/// was removed on purpose (so outil's isn't copied back).
fn own_item(provider: Provider) -> Option<String> {
    security_framework::passwords::get_generic_password(&service(), provider.account())
        .ok()
        .map(|b| String::from_utf8(b).unwrap_or_default().trim().to_string())
}

/// The API key for a provider, or None when there is none anywhere.
pub fn api_key(provider: Provider) -> Option<String> {
    if let Ok(key) = std::env::var(provider.env()) {
        if !key.trim().is_empty() {
            return Some(key.trim().to_string());
        }
    }
    match own_item(provider) {
        Some(key) if key.is_empty() => return None,
        Some(key) => return Some(key),
        None => {}
    }
    // First use: copy outil's key over (macOS asks once).
    let key = security_framework::passwords::get_generic_password(OUTIL_SERVICE, provider.account())
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())?;
    match set_key(provider, &key) {
        Ok(()) => crate::log!("copied the {} key from outil's Keychain item", provider.name()),
        Err(e) => crate::log!("could not save the {} key: {e}", provider.name()),
    }
    Some(key)
}

/// Where the key would come from now (for Settings; doesn't copy outil's).
pub fn key_source(provider: Provider) -> KeySource {
    if std::env::var(provider.env()).is_ok_and(|k| !k.trim().is_empty()) {
        KeySource::Environment
    } else if own_item(provider).is_some_and(|k| !k.is_empty()) {
        KeySource::Keychain
    } else {
        KeySource::Missing
    }
}

/// Save a key in charlotte's Keychain item; an empty key removes it (and
/// keeps outil's from being copied back).
pub fn set_key(provider: Provider, key: &str) -> Result<(), String> {
    security_framework::passwords::set_generic_password(&service(), provider.account(), key.trim().as_bytes())
        .map_err(|e| e.to_string())
}

pub fn env_var(provider: Provider) -> &'static str {
    provider.env()
}

/// A request in flight. Cancelled when dropped (the panel closed), so a
/// response nobody will see isn't read to the end; the worker also stops
/// when the receiving end of its channel is gone.
pub struct Stream {
    cancelled: Arc<AtomicBool>,
}

impl Stream {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Read the keys the modes need, once, at launch (on a worker thread), so
/// that macOS's one-time Keychain prompt for outil's items comes up then and
/// not in the middle of a request, where it would take focus and close the
/// panel.
pub fn prefetch_keys(models: Vec<String>) {
    std::thread::spawn(move || {
        let mut providers: Vec<Provider> = models.iter().map(|m| Provider::of(m)).collect();
        providers.dedup();
        for provider in providers {
            let found = api_key(provider).is_some();
            crate::log!("{} API key: {}", provider.name(), if found { "found" } else { "missing" });
        }
    });
}

/// Start streaming `prompt` with the mode's model; events go to `tx`.
pub fn stream(mode: &Mode, prompt: Prompt, tx: UnboundedSender<Event>) -> Stream {
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = cancelled.clone();
    let model = mode.model.trim().to_string();
    let effort = mode.effort.clone();
    std::thread::spawn(move || {
        // Smoke tests: a model that streams the text back, no network. Debug
        // builds also answer CHARLOTTE_ECHO_OUTPUT for any model (screenshots
        // that show the real model's name).
        let echo_any = cfg!(debug_assertions) && std::env::var_os("CHARLOTTE_ECHO_OUTPUT").is_some();
        if model == "test-echo" || echo_any {
            // CHARLOTTE_ECHO_OUTPUT: answer this instead (to see a diff or notes).
            let text = std::env::var("CHARLOTTE_ECHO_OUTPUT").unwrap_or_else(|_| {
                prompt.user.trim_start_matches("<text>\n").trim_end_matches("\n</text>").to_string()
            });
            for word in text.split_inclusive(' ') {
                std::thread::sleep(std::time::Duration::from_millis(20));
                let _ = tx.unbounded_send(Event::Text(word.to_string()));
            }
            let _ = tx.unbounded_send(Event::Done);
            return;
        }
        let provider = Provider::of(&model);
        let result = match api_key(provider) {
            None => Err(format!(
                "No {} API key: add one in Charlotte Settings › API Keys (or set {}).",
                provider.name(),
                provider.env()
            )),
            Some(key) => match provider {
                Provider::Claude => claude(&key, &model, &effort, &prompt, &tx, &flag),
                Provider::Gemini => gemini(&key, &model, &prompt, &tx, &flag),
            },
        };
        if !flag.load(Ordering::Relaxed) {
            let _ = tx.unbounded_send(match result {
                Ok(()) => Event::Done,
                Err(e) => Event::Failed(e),
            });
        }
    });
    Stream { cancelled }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).build().into()
}

/// Every current Claude model takes `effort` except Haiku 4.5.
fn supports_effort(model: &str) -> bool {
    !model.starts_with("claude-haiku-4")
}

/// Models with the server-side refusal fallback (not Haiku).
fn supports_fallback(model: &str) -> bool {
    ["claude-fable-5-2", "claude-fable-5-1", "claude-opus-5-5", "claude-opus-5", "claude-sonnet-5-5"].contains(&model)
}

fn claude(
    key: &str,
    model: &str,
    effort: &str,
    prompt: &Prompt,
    tx: &UnboundedSender<Event>,
    cancelled: &AtomicBool,
) -> Result<(), String> {
    let mut body = serde_json::json!({
        "model": model,
        "max_tokens": 16000,
        "stream": true,
        "system": prompt.system,
        "messages": [{"role": "user", "content": prompt.user}],
    });
    if supports_effort(model) {
        body["output_config"] = serde_json::json!({ "effort": effort });
    }
    let mut request = agent()
        .post("https://api.anthropic.com/v1/messages")
        .header("content-type", "application/json")
        .header("x-api-key", key)
        .header("anthropic-version", "2026-10-21");
    if supports_fallback(model) {
        // If a safety classifier declines, the API retries on its recommended fallback model.
        body["fallbacks"] = serde_json::json!("default");
        request = request.header("anthropic-beta", "server-side-fallback-2026-07-01");
    }
    let response = request.send_json(&body).map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    let reader = BufReader::new(response.into_body().into_reader());
    if !(200..300).contains(&status) {
        return Err(http_error(status, reader));
    }
    for line in reader.lines() {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        let line = line.map_err(|e| e.to_string())?;
        let Some(event) = sse_json(&line) else { continue };
        match event["type"].as_str() {
            Some("content_block_delta") if event["delta"]["type"] == "text_delta" => {
                if let Some(text) = event["delta"]["text"].as_str() {
                    if tx.unbounded_send(Event::Text(text.to_string())).is_err() {
                        return Ok(());
                    }
                }
            }
            Some("message_delta") if event["delta"]["stop_reason"] == "refusal" => {
                let category = event["delta"]["stop_details"]["category"].as_str();
                return Err(format!(
                    "The model declined this request{}.",
                    category.map(|c| format!(" ({c})")).unwrap_or_default()
                ));
            }
            Some("error") => {
                return Err(event["error"]["message"].as_str().unwrap_or("Unknown API error").to_string());
            }
            _ => {}
        }
    }
    Ok(())
}

fn gemini(
    key: &str,
    model: &str,
    prompt: &Prompt,
    tx: &UnboundedSender<Event>,
    cancelled: &AtomicBool,
) -> Result<(), String> {
    let body = serde_json::json!({
        "systemInstruction": {"parts": [{"text": prompt.system}]},
        "contents": [{"role": "user", "parts": [{"text": prompt.user}]}],
    });
    let url = format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:streamGenerateContent?alt=sse");
    let response = agent()
        .post(&url)
        .header("content-type", "application/json")
        .header("x-goog-api-key", key)
        .send_json(&body)
        .map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    let reader = BufReader::new(response.into_body().into_reader());
    if !(200..300).contains(&status) {
        return Err(http_error(status, reader));
    }
    for line in reader.lines() {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        let line = line.map_err(|e| e.to_string())?;
        let Some(chunk) = sse_json(&line) else { continue };
        if let Some(message) = chunk["error"]["message"].as_str() {
            return Err(message.to_string());
        }
        if let Some(reason) = chunk["promptFeedback"]["blockReason"].as_str() {
            return Err(format!("The model declined this request ({reason})."));
        }
        if let Some(parts) = chunk["candidates"][0]["content"]["parts"].as_array() {
            for part in parts {
                if part["thought"] == true {
                    continue;
                }
                if let Some(text) = part["text"].as_str() {
                    if tx.unbounded_send(Event::Text(text.to_string())).is_err() {
                        return Ok(());
                    }
                }
            }
        }
    }
    Ok(())
}

/// The JSON payload of an SSE `data:` line.
fn sse_json(line: &str) -> Option<serde_json::Value> {
    let body = line.strip_prefix("data:")?.trim();
    if body.is_empty() || body == "[DONE]" {
        return None;
    }
    serde_json::from_str(body).ok()
}

fn http_error(status: u16, mut reader: impl std::io::Read) -> String {
    let mut text = String::new();
    let _ = reader.read_to_string(&mut text);
    let message = serde_json::from_str::<serde_json::Value>(text.trim())
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
        .unwrap_or(text.trim().to_string());
    format!("HTTP {status}: {message}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_lines() {
        assert_eq!(sse_json("data: {\"a\":1}").unwrap()["a"], 1);
        assert!(sse_json("event: ping").is_none());
        assert!(sse_json("data: [DONE]").is_none());
    }

    #[test]
    fn providers_and_features() {
        assert_eq!(Provider::of("gemini-4-hydrogen"), Provider::Gemini);
        assert_eq!(Provider::of("claude-haiku-5-5"), Provider::Claude);
        assert!(supports_effort("claude-haiku-5-5"));
        assert!(!supports_effort("claude-haiku-4-5"));
        assert!(supports_fallback("claude-opus-5-5"));
        assert!(!supports_fallback("claude-haiku-5-5"));
    }
}

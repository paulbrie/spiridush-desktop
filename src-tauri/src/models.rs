//! Local models: Spiridush asks this computer's Ollama through the app (`{t:"cmd", type:"ollama", args:{method,
//! path, body?}}`, bridge.rs) and gets the answer as it comes: a `{t:"chunk", head:{status, contentType}}` frame,
//! the body's pieces as `{t:"chunk", data}`, then the `{t:"result"}`. Only when the owner allows it (`allow.models`,
//! a pairing can allow nothing else), only to the one address in the settings (this computer's Ollama by default),
//! and only the calls that list, describe and answer: nothing that pulls, makes, copies or removes a model.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{json, Value};

use crate::bridge::Bridge;
use crate::overlay;

pub const DEFAULT_URL: &str = "http://127.0.0.1:11434";

/// An answer bigger than this is cut off (a chat streams its tokens, so it stays far below).
const MAX_BODY: usize = 32 * 1024 * 1024;

/// Ollama's API calls Spiridush may make here (its own API and its OpenAI-shaped one), by method and path.
pub fn allowed(method: &str, path: &str) -> Result<(), String> {
    let p = path.split('?').next().unwrap_or("").trim_end_matches('/');
    let ok = matches!(
        (method, p),
        ("GET", "") | ("HEAD", "") | ("GET", "/api/tags") | ("GET", "/api/ps") | ("GET", "/api/version")
            | ("POST", "/api/show") | ("POST", "/api/chat") | ("POST", "/api/generate") | ("POST", "/api/embed") | ("POST", "/api/embeddings")
            | ("GET", "/v1/models") | ("POST", "/v1/chat/completions") | ("POST", "/v1/completions") | ("POST", "/v1/embeddings")
    );
    if ok {
        Ok(())
    } else {
        Err(format!("{method} {} isn't relayed: only Ollama's list, show, chat, generate and embed calls are", if p.is_empty() { "/" } else { p }))
    }
}

/// The address as typed → one to call: "localhost:11434" → "http://localhost:11434"; empty → Ollama's default.
pub fn norm_url(raw: &str) -> String {
    let s = raw.trim().trim_end_matches('/');
    if s.is_empty() {
        DEFAULT_URL.into()
    } else if !s.contains("://") {
        format!("http://{s}")
    } else {
        s.to_string()
    }
}

/// The models Ollama has (`/api/tags`), for the state Spiridush shows and the settings page: their names and
/// sizes, or why it can't be reached.
pub async fn list(url: &str) -> Value {
    let Ok(client) = reqwest::Client::builder().timeout(Duration::from_secs(4)).build() else {
        return json!({ "url": url, "error": "no HTTP client" });
    };
    match client.get(format!("{url}/api/tags")).send().await {
        Ok(res) if res.status().is_success() => {
            let v: Value = res.json().await.unwrap_or(Value::Null);
            let list: Vec<Value> = v["models"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .take(50)
                .map(|m| json!({ "name": m["name"], "size": m["size"], "family": m["details"]["family"], "parameters": m["details"]["parameter_size"] }))
                .collect();
            json!({ "url": url, "list": list })
        }
        Ok(res) => json!({ "url": url, "error": format!("HTTP {}", res.status()) }),
        Err(e) => json!({ "url": url, "error": format!("not reachable ({})", e.without_url()) }),
    }
}

/// Relay one call and answer it in pieces: the head, the body as it comes (whole UTF-8 characters only), the result.
pub async fn relay(b: &Arc<Bridge>, id: Value, a: &Value) {
    let done = |ok: bool, data: Value, error: Option<String>| json!({ "t": "result", "id": id.clone(), "ok": ok, "data": data, "error": error });
    let refuse = |why: String| done(false, Value::Null, Some(why));
    let cfg = b.config();
    if cfg.paused {
        b.send(refuse("paused on this computer: its owner has to resume it (the tray icon)".into()));
        return;
    }
    if !cfg.allow.models {
        b.send(refuse("Local models are switched off on this computer (its settings)".into()));
        return;
    }
    let method = a["method"].as_str().unwrap_or("POST").to_uppercase();
    let path = a["path"].as_str().unwrap_or("");
    if let Err(e) = allowed(&method, path) {
        b.send(refuse(e));
        return;
    }
    let base = norm_url(&cfg.ollama);
    let client = match reqwest::Client::builder().connect_timeout(Duration::from_secs(5)).build() {
        Ok(c) => c,
        Err(e) => {
            b.send(refuse(e.to_string()));
            return;
        }
    };
    let url = format!("{base}{path}");
    let mut req = match method.as_str() {
        "GET" => client.get(&url),
        "HEAD" => client.head(&url),
        _ => client.post(&url),
    };
    if let Some(body) = a.get("body").filter(|v| !v.is_null()) {
        req = req.json(body);
    }
    let model = a["body"]["model"].as_str().unwrap_or("").to_string();
    let by = a["by"].as_str().unwrap_or("Spiridush").to_string();
    b.model_run_began();
    overlay::show(&b.app, None, &by, &if model.is_empty() { "asking your models".to_string() } else { format!("asking {model}") });
    let res = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            b.model_run_ended();
            b.send(refuse(format!("Ollama at {base} didn't answer ({})", e.without_url())));
            return;
        }
    };
    let status = res.status().as_u16();
    let ctype = res.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("application/json").to_string();
    b.send(json!({ "t": "chunk", "id": id.clone(), "head": { "status": status, "contentType": ctype } }));
    let mut stream = res.bytes_stream();
    let mut total = 0usize;
    let mut carry: Vec<u8> = Vec::new();
    let mut err: Option<String> = None;
    while let Some(piece) = stream.next().await {
        match piece {
            Ok(bytes) => {
                total += bytes.len();
                if total > MAX_BODY {
                    err = Some(format!("the answer passed {} MB and was cut off", MAX_BODY / (1024 * 1024)));
                    break;
                }
                carry.extend_from_slice(&bytes);
                // Only whole characters go out: a multi-byte one split across two pieces waits for its rest.
                let valid = match std::str::from_utf8(&carry) {
                    Ok(_) => carry.len(),
                    Err(e) => e.valid_up_to(),
                };
                if valid > 0 {
                    let text = String::from_utf8_lossy(&carry[..valid]).into_owned();
                    carry.drain(..valid);
                    b.send(json!({ "t": "chunk", "id": id.clone(), "data": text }));
                }
            }
            Err(e) => {
                err = Some(format!("the answer broke off ({})", e.without_url()));
                break;
            }
        }
    }
    if err.is_none() && !carry.is_empty() {
        b.send(json!({ "t": "chunk", "id": id.clone(), "data": String::from_utf8_lossy(&carry).into_owned() }));
    }
    b.model_run_ended();
    match err {
        Some(e) => b.send(refuse(e)),
        None => b.send(done(true, json!({ "status": status, "bytes": total }), None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relays_the_answering_calls_and_nothing_that_changes_the_models() {
        assert!(allowed("GET", "/api/tags").is_ok());
        assert!(allowed("GET", "/api/tags?x=1").is_ok());
        assert!(allowed("POST", "/api/chat").is_ok());
        assert!(allowed("POST", "/api/generate/").is_ok());
        assert!(allowed("POST", "/v1/chat/completions").is_ok());
        assert!(allowed("GET", "").is_ok());
        assert!(allowed("POST", "/api/pull").is_err());
        assert!(allowed("DELETE", "/api/delete").is_err());
        assert!(allowed("POST", "/api/create").is_err());
        assert!(allowed("GET", "/api/chat").is_err());
        assert!(allowed("POST", "/api/tags").is_err());
        assert!(allowed("GET", "/../etc").is_err());
        assert_eq!(allowed("POST", "/api/pull").unwrap_err(), "POST /api/pull isn't relayed: only Ollama's list, show, chat, generate and embed calls are");
    }

    #[test]
    fn takes_the_address_as_typed() {
        assert_eq!(norm_url(""), "http://127.0.0.1:11434");
        assert_eq!(norm_url("  localhost:11434/ "), "http://localhost:11434");
        assert_eq!(norm_url("https://models.lan/"), "https://models.lan");
    }
}

//! The connection to Spiridush: one WebSocket to `<server>/browser-ws` (genie-local's admin/server/browser-bridge.mjs,
//! the same hub as the Chrome extension; the protocol is its admin/docs/remote-control-protocol.md), kept open and
//! reconnected. Pairing claims a one-time code from Spiridush's Remote Control page and keeps the token it gets;
//! after that every connection says hello with the token. Both say the protocol this app speaks (`proto`). Commands
//! come as `{t:"cmd", id, type, args}` and are answered `{t:"result", id, ok, data | error}` (actions.rs); an
//! `ollama` command is answered in pieces first (`{t:"chunk", id, head | data}`, models.rs).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio_tungstenite::tungstenite::Message;

use crate::actions;
use crate::config::{norm_server, socket_url, Allow, Config};
use crate::models;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The Remote Control protocol this app speaks, sent in its claim and hello (absent, as before 0.3.1, means 1). Up
/// only with the hub's: the protocol doc's "Versions".
pub const PROTO: u64 = 1;

/// The hub's close code for a client older than it serves: keep the token (an updated app says hello with it) and
/// say to update, never retrying every few seconds.
pub const TOO_OLD: u16 = 4426;

/// Where the latest builds are (this repo's rolling release); the server's Remote Control page links to them too.
pub const DOWNLOAD_URL: &str = "https://github.com/paulbrie/spiridush-desktop/releases/tag/desktop-latest";

/// Refused as too old, the next try waits this long unless woken (Reconnect, a new pairing): an update restarts the
/// app anyway, and the hub may lower its minimum again.
const TOO_OLD_WAIT: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone, Serialize, Default)]
pub struct Status {
    /// idle (not paired) | connecting | connected | disconnected | outdated (this server needs a newer app)
    pub state: String,
    pub error: String,
    /// the protocol the hub speaks and the oldest it serves, as its last paired, welcome or refused frame said
    /// (none from a hub before the field)
    pub hub_proto: Option<u64>,
    pub min_proto: Option<u64>,
    /// refused as too old for this server (close 4426): the hub's reason, until a pairing or hello works
    pub outdated: Option<String>,
}

/// What the app does after the hub closed its socket with `code` (the protocol doc's close codes).
#[derive(Debug, PartialEq)]
pub enum AfterClose {
    /// 4401: the pairing can't work (revoked, unknown, unpaired, a wrong code): forget the token, wait for a new one
    Forget,
    /// 4409: another copy took over: try again much later
    Later(Duration),
    /// 4426: this server needs a newer app: keep the token, say so, try again only much later or when asked
    Outdated(Duration),
    /// anything else (a hub error, the network, a restart): retry with the backoff
    Retry,
}

pub fn after_close(code: u16) -> AfterClose {
    match code {
        4401 => AfterClose::Forget,
        4409 => AfterClose::Later(Duration::from_secs(300)),
        TOO_OLD => AfterClose::Outdated(TOO_OLD_WAIT),
        _ => AfterClose::Retry,
    }
}

/// The first frame on a socket: the claim of a one-time code, else the hello with the token; both say our protocol.
pub fn first_frame(claim: Option<(&str, &str)>, token: Option<&str>, info: Value) -> Value {
    match claim {
        Some((code, name)) => json!({ "t": "claim", "kind": "desktop", "code": code, "name": name, "info": info, "proto": PROTO }),
        None => json!({ "t": "hello", "token": token, "info": info, "proto": PROTO }),
    }
}

/// The hub's protocol and minimum from a paired, welcome or refused frame, when it says them (`None` otherwise).
pub fn hub_protocol(v: &Value) -> (Option<u64>, Option<u64>) {
    (v["proto"].as_u64(), v["minProto"].as_u64())
}

pub struct Bridge {
    pub app: AppHandle,
    cfg_path: PathBuf,
    cfg: Mutex<Config>,
    status: Mutex<Status>,
    /// wakes the connection loop: paired, unpaired, reconnect
    wake: Notify,
    /// drops the current socket (unpair)
    hangup: Notify,
    claim: Mutex<Option<(String, String, oneshot::Sender<Result<String, String>>)>>,
    out: Mutex<Option<mpsc::UnboundedSender<String>>>,
    /// ui_tree refs → their middle (logical points, global), for click {ref}
    pub refs: Mutex<HashMap<String, (f64, f64)>>,
    /// the models this computer's Ollama has, as last looked up (models::list), for the state and the settings page
    models: Mutex<Value>,
    /// looks the models up again now (the address or the switch changed)
    models_wake: Notify,
    /// model calls under way (the tray says so)
    runs: AtomicUsize,
}

impl Bridge {
    pub fn new(app: AppHandle, cfg_path: PathBuf) -> Arc<Bridge> {
        let cfg = Config::load(&cfg_path);
        Arc::new(Bridge {
            app,
            cfg_path,
            cfg: Mutex::new(cfg),
            status: Mutex::new(Status { state: "idle".into(), ..Default::default() }),
            wake: Notify::new(),
            hangup: Notify::new(),
            claim: Mutex::new(None),
            out: Mutex::new(None),
            refs: Mutex::new(HashMap::new()),
            models: Mutex::new(Value::Null),
            models_wake: Notify::new(),
            runs: AtomicUsize::new(0),
        })
    }

    pub fn config(&self) -> Config {
        self.cfg.lock().unwrap().clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut Config)) {
        let mut c = self.cfg.lock().unwrap();
        f(&mut c);
        c.save(&self.cfg_path);
        drop(c);
        self.models_wake.notify_one();
        self.changed();
    }

    /// Look up the models Ollama has (when allowed; none otherwise) and keep them for the state.
    pub async fn refresh_models(&self) {
        let c = self.config();
        let v = if c.allow.models { models::list(&models::norm_url(&c.ollama)).await } else { Value::Null };
        *self.models.lock().unwrap() = v;
    }

    pub fn models(&self) -> Value {
        self.models.lock().unwrap().clone()
    }

    pub fn model_run_began(&self) {
        self.runs.fetch_add(1, Ordering::Relaxed);
        self.changed();
    }

    pub fn model_run_ended(&self) {
        self.runs.fetch_sub(1, Ordering::Relaxed);
        self.changed();
    }

    pub fn model_runs(&self) -> usize {
        self.runs.load(Ordering::Relaxed)
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    /// What the hub said of its protocol (paired, welcome, refused), when it said it.
    fn note_hub_protocol(&self, v: &Value) {
        let (proto, min) = hub_protocol(v);
        let mut s = self.status.lock().unwrap();
        if proto.is_some() {
            s.hub_proto = proto;
        }
        if min.is_some() {
            s.min_proto = min;
        }
    }

    fn set_status(&self, state: &str, error: Option<String>) {
        {
            let mut s = self.status.lock().unwrap();
            s.state = state.into();
            if let Some(e) = error {
                s.error = e;
            } else if state == "connected" {
                s.error.clear();
            }
        }
        self.changed();
    }

    /// Tell the windows (settings, chat, overlays) and the tray that something changed, and Spiridush our state.
    pub fn changed(&self) {
        let _ = self.app.emit("bridge-state", self.ui_state());
        crate::tray::refresh(&self.app);
        self.report_state();
    }

    pub fn ui_state(&self) -> Value {
        let c = self.config();
        let s = self.status();
        json!({
            "server": c.server, "paired": c.token.is_some(), "name": c.name, "linkId": c.link_id,
            "paused": c.paused, "allow": c.allow, "status": s.state, "error": s.error, "version": VERSION,
            "proto": PROTO, "hubProto": s.hub_proto, "minProto": s.min_proto, "outdated": s.outdated, "download": DOWNLOAD_URL,
            "os": actions::os_name(), "hostname": actions::hostname(), "user": actions::username(),
            "ollama": c.ollama, "models": self.models(), "runs": self.model_runs(),
        })
    }

    pub fn send(&self, msg: Value) {
        if let Some(tx) = self.out.lock().unwrap().as_ref() {
            let _ = tx.send(msg.to_string());
        }
    }

    /// Our state, for Spiridush's Remote Control page: the displays, what this computer's owner allows, the models.
    pub fn report_state(&self) {
        let c = self.config();
        self.send(json!({ "t": "state", "state": {
            "displays": if c.allow.screen { actions::displays().unwrap_or_default() } else { vec![] },
            "os": actions::os_name(), "hostname": actions::hostname(), "user": actions::username(),
            "paused": c.paused, "allow": c.allow, "version": VERSION, "permissions": actions::permissions(),
            "models": self.models(), "runs": self.model_runs(),
        }}));
    }

    /// Pair with a one-time code from Spiridush's Remote Control page. Resolves with the name Spiridush gave this
    /// computer. `models_only`: this pairing allows nothing but the local models (set before the claim, so the first
    /// command already meets it); otherwise the switches stay as they are.
    pub async fn pair(self: &Arc<Self>, server: &str, code: &str, name: &str, models_only: bool) -> Result<String, String> {
        let server = norm_server(server)?;
        let (tx, rx) = oneshot::channel();
        // a new try: whether this server wants a newer app is said again by its answer
        self.status.lock().unwrap().outdated = None;
        self.update(|c| {
            c.server = server.clone();
            c.token = None;
            c.link_id = None;
            if models_only {
                c.allow = Allow::models_only();
            }
        });
        *self.claim.lock().unwrap() = Some((code.trim().to_string(), name.trim().to_string(), tx));
        self.hangup.notify_waiters();
        self.wake.notify_one();
        match tokio::time::timeout(Duration::from_secs(20), rx).await {
            Ok(Ok(r)) => r,
            _ => {
                self.claim.lock().unwrap().take();
                Err(format!("no answer from {server}"))
            }
        }
    }

    pub fn unpair(&self) {
        self.send(json!({ "t": "unpair" }));
        self.status.lock().unwrap().outdated = None;
        self.update(|c| {
            c.token = None;
            c.link_id = None;
        });
        self.hangup.notify_waiters();
        self.wake.notify_one();
    }

    pub fn reconnect(&self) {
        self.hangup.notify_waiters();
        self.wake.notify_one();
    }

    /// The connection, for as long as the app runs.
    pub async fn run(self: Arc<Self>) {
        let mut backoff = 1u64;
        loop {
            let cfg = self.config();
            let claiming = self.claim.lock().unwrap().is_some();
            if cfg.server.is_empty() || (cfg.token.is_none() && !claiming) {
                self.set_status("idle", None);
                self.wake.notified().await;
                continue;
            }
            self.set_status("connecting", None);
            let url = socket_url(&cfg.server);
            let ws = match tokio::time::timeout(Duration::from_secs(15), tokio_tungstenite::connect_async(url.as_str())).await {
                Ok(Ok((ws, _))) => ws,
                Ok(Err(e)) => {
                    self.fail_claim(format!("can't reach {}: {e}", cfg.server));
                    self.set_status("disconnected", Some(format!("can't reach {}", cfg.server)));
                    self.pause_before_retry(&mut backoff).await;
                    continue;
                }
                Err(_) => {
                    self.fail_claim(format!("{} didn't answer", cfg.server));
                    self.set_status("disconnected", Some(format!("{} didn't answer", cfg.server)));
                    self.pause_before_retry(&mut backoff).await;
                    continue;
                }
            };
            let (mut write, mut read) = ws.split();
            let (tx, mut rx) = mpsc::unbounded_channel::<String>();

            let first = match self.claim.lock().unwrap().as_ref() {
                Some((code, name, _)) => first_frame(Some((code, name)), None, actions::info()),
                None => first_frame(None, cfg.token.as_deref(), actions::info()),
            };
            if write.send(Message::text(first.to_string())).await.is_err() {
                self.pause_before_retry(&mut backoff).await;
                continue;
            }
            *self.out.lock().unwrap() = Some(tx.clone());

            let writer = tokio::spawn(async move {
                while let Some(m) = rx.recv().await {
                    if write.send(Message::text(m)).await.is_err() {
                        break;
                    }
                }
                let _ = write.close().await;
            });
            // Traffic every 20 s keeps proxies from dropping a quiet socket.
            let pinger = {
                let tx = tx.clone();
                tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(Duration::from_secs(20)).await;
                        if tx.send(json!({ "t": "ping" }).to_string()).is_err() {
                            break;
                        }
                    }
                })
            };

            // Our state again every minute: displays come and go, and on macOS the list is empty until Screen
            // Recording is allowed, which can happen after we connected; the models come and go too, and are
            // looked up at once when the switch or the address changes.
            let reporter = {
                let me = Arc::clone(&self);
                tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                            _ = me.models_wake.notified() => {}
                        }
                        me.refresh_models().await;
                        me.report_state();
                    }
                })
            };

            let mut closed: Option<(u16, String)> = None;
            loop {
                tokio::select! {
                    _ = self.hangup.notified() => break,
                    m = read.next() => match m {
                        Some(Ok(Message::Text(t))) => {
                            if let Ok(v) = serde_json::from_str::<Value>(t.as_str()) {
                                self.on_message(v, &mut backoff);
                            }
                        }
                        Some(Ok(Message::Close(frame))) => {
                            closed = frame.map(|f| (u16::from(f.code), f.reason.to_string()));
                            break;
                        }
                        Some(Ok(_)) => {}
                        Some(Err(_)) | None => break,
                    }
                }
            }
            *self.out.lock().unwrap() = None;
            pinger.abort();
            reporter.abort();
            writer.abort();

            let (code, reason) = closed.unwrap_or((1006, String::new()));
            let after = after_close(code);
            if let AfterClose::Outdated(_) = after {
                // This server needs a newer app: the token is kept, and Settings says so with the download address.
                let why = if reason.is_empty() { "this server needs a newer Spiridush Desktop".to_string() } else { reason.clone() };
                self.status.lock().unwrap().outdated = Some(why.clone());
                self.set_status("outdated", Some(why));
            } else if !reason.is_empty() {
                self.set_status("disconnected", Some(reason.clone()));
            } else {
                self.set_status("disconnected", None);
            }
            self.fail_claim(if reason.is_empty() { "the connection closed".into() } else { reason.clone() });
            match after {
                AfterClose::Forget => {
                    // revoked, or a token Spiridush doesn't know: wait for a new pairing
                    self.update(|c| {
                        c.token = None;
                        c.link_id = None;
                    });
                    continue;
                }
                // A newer connection with our token took over (a second copy of the app, where the single-instance
                // check couldn't see this one), or this server needs a newer app: try again much later, in case
                // that one is gone, or the server serves this one again, by then.
                AfterClose::Later(wait) | AfterClose::Outdated(wait) => {
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => {}
                        _ = self.wake.notified() => {}
                    }
                    continue;
                }
                AfterClose::Retry => {}
            }
            self.pause_before_retry(&mut backoff).await;
        }
    }

    fn fail_claim(&self, why: String) {
        if let Some((_, _, tx)) = self.claim.lock().unwrap().take() {
            let _ = tx.send(Err(why));
        }
    }

    async fn pause_before_retry(&self, backoff: &mut u64) {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(*backoff)) => {}
            _ = self.wake.notified() => {}
        }
        *backoff = (*backoff * 2).min(30);
    }

    fn on_message(self: &Arc<Self>, v: Value, backoff: &mut u64) {
        match v["t"].as_str().unwrap_or("") {
            "paired" => {
                let token = v["token"].as_str().map(String::from);
                let name = v["name"].as_str().unwrap_or("").to_string();
                self.note_hub_protocol(&v);
                self.status.lock().unwrap().outdated = None;
                self.update(|c| {
                    c.token = token;
                    c.link_id = v["id"].as_i64();
                    c.name = name.clone();
                });
                *backoff = 1;
                self.set_status("connected", None);
                if let Some((_, _, tx)) = self.claim.lock().unwrap().take() {
                    let _ = tx.send(Ok(name));
                }
                crate::enable_autostart(&self.app);
            }
            "welcome" => {
                let name = v["name"].as_str().unwrap_or("").to_string();
                self.note_hub_protocol(&v);
                self.status.lock().unwrap().outdated = None;
                self.update(|c| {
                    c.name = name;
                    c.link_id = v["id"].as_i64();
                });
                *backoff = 1;
                self.set_status("connected", None);
            }
            "refused" => {
                let why = v["reason"].as_str().unwrap_or("refused").to_string();
                self.note_hub_protocol(&v);
                self.status.lock().unwrap().error = why;
            }
            "cmd" => {
                let me = Arc::clone(self);
                tauri::async_runtime::spawn(async move {
                    let id = v["id"].clone();
                    let kind = v["type"].as_str().unwrap_or("").to_string();
                    let args = v.get("args").cloned().unwrap_or(json!({}));
                    if kind == "ollama" {
                        models::relay(&me, id, &args).await;
                        return;
                    }
                    let reply = match actions::run(&me, &kind, &args).await {
                        Ok(data) => json!({ "t": "result", "id": id, "ok": true, "data": data }),
                        Err(e) => json!({ "t": "result", "id": id, "ok": false, "error": e }),
                    };
                    me.send(reply);
                });
            }
            _ => {}
        }
    }
}

pub fn bridge(app: &AppHandle) -> Arc<Bridge> {
    app.state::<Arc<Bridge>>().inner().clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_its_protocol_in_the_claim_and_the_hello() {
        let info = json!({ "version": VERSION });
        let claim = first_frame(Some(("ABCD-2345", "Ana's Mac")), None, info.clone());
        assert_eq!(claim, json!({ "t": "claim", "kind": "desktop", "code": "ABCD-2345", "name": "Ana's Mac", "info": info, "proto": 1 }));
        let hello = first_frame(None, Some("tok"), info.clone());
        assert_eq!(hello, json!({ "t": "hello", "token": "tok", "info": info, "proto": 1 }));
        assert_eq!(PROTO, 1);
    }

    #[test]
    fn reads_the_hubs_protocol_when_it_says_it() {
        // a hub before the field: nothing, and the frame still reads as before
        let old = json!({ "t": "welcome", "id": 3, "name": "mac" });
        assert_eq!(hub_protocol(&old), (None, None));
        let new = json!({ "t": "welcome", "id": 3, "name": "mac", "proto": 2, "minProto": 1, "later": "ignored" });
        assert_eq!(hub_protocol(&new), (Some(2), Some(1)));
        let refused = json!({ "t": "refused", "reason": "too old", "code": 4426, "proto": 3, "minProto": 3 });
        assert_eq!(hub_protocol(&refused), (Some(3), Some(3)));
    }

    #[test]
    fn keeps_its_token_when_refused_as_too_old_and_forgets_it_only_on_4401() {
        assert_eq!(after_close(4401), AfterClose::Forget);
        assert_eq!(after_close(TOO_OLD), AfterClose::Outdated(Duration::from_secs(6 * 3600)));
        assert_eq!(after_close(4426), after_close(TOO_OLD));
        assert_eq!(after_close(4409), AfterClose::Later(Duration::from_secs(300)));
        for code in [1000, 1006, 1011, 4429, 4500] {
            assert_eq!(after_close(code), AfterClose::Retry, "{code}");
        }
    }
}

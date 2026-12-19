//! The web app on the phone: a small HTTP server on 127.0.0.1 (put on an
//! HTTPS address the phone reaches by `tailscale serve`, or another proxy)
//! with the page, its service worker and a JSON API, and Web Push to wake the
//! phone. Paired devices hold a random token; only its hash is kept here.

use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tiny_http::{Header, Method, Request, Response, Server};

use super::bridge::{Action, Bridge, Channel, Item, Kind};
use super::text::{agent_name, cut};
use super::webpush::{self, Sent, Subscription};
use super::Device;
use crate::pty::now_ms;

const INDEX: &str = include_str!("web/index.html");
const APP: &str = include_str!("web/app.js");
const SW: &str = include_str!("web/sw.js");
const MANIFEST: &str = include_str!("web/manifest.webmanifest");
const ICON_256: &[u8] = include_bytes!("../../icons/128x128@2x.png");
const ICON_512: &[u8] = include_bytes!("../../icons/icon.png");

/// Wrong pairing codes before the code is thrown away.
const PAIR_TRIES: u32 = 5;

pub struct Web {
    bridge: Arc<Bridge>,
    push: ureq::Agent,
    failed_pairs: Mutex<u32>,
    /// Device id → when its last-seen time was saved.
    seen: Mutex<HashMap<String, u64>>,
    /// When a device last asked for the state: the app is open on it.
    polled: Mutex<Option<std::time::Instant>>,
}

/// The app asks every few seconds while it is on screen.
const OPEN_WITHIN: Duration = Duration::from_secs(30);

/// Starts serving; the web channel then gets every item.
pub fn start(bridge: Arc<Bridge>, port: u16) -> Result<Arc<Web>> {
    let server = Server::http(("127.0.0.1", port)).map_err(|e| anyhow!("cannot listen on port {port}: {e}"))?;
    let web = Arc::new(Web {
        bridge,
        push: ureq::Agent::config_builder()
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(20)))
            .user_agent("Haze")
            .build()
            .into(),
        failed_pairs: Mutex::new(0),
        seen: Default::default(),
        polled: Mutex::new(None),
    });
    let me = web.clone();
    thread::spawn(move || {
        for req in server.incoming_requests() {
            let me = me.clone();
            thread::spawn(move || me.handle(req));
        }
    });
    Ok(web)
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid header")
}

fn respond(req: Request, status: u16, content_type: &str, body: Vec<u8>, cache: bool) {
    let mut resp = Response::from_data(body)
        .with_status_code(status)
        .with_header(header("Content-Type", content_type))
        .with_header(header("X-Content-Type-Options", "nosniff"))
        .with_header(header("Referrer-Policy", "no-referrer"))
        .with_header(header("X-Frame-Options", "DENY"))
        .with_header(header(
            "Content-Security-Policy",
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'",
        ));
    if !cache {
        resp = resp.with_header(header("Cache-Control", "no-store"));
    }
    let _ = req.respond(resp);
}

fn json_reply(req: Request, status: u16, body: Value) {
    respond(req, status, "application/json", body.to_string().into_bytes(), false);
}

fn token_hash(token: &str) -> String {
    Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn new_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

#[derive(Deserialize)]
struct PairBody {
    code: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActBody {
    action: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    terminal: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    key: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    on: bool,
}

#[derive(Deserialize)]
struct SubscribeBody {
    endpoint: String,
    keys: SubscribeKeys,
}

#[derive(Deserialize)]
struct SubscribeKeys {
    p256dh: String,
    auth: String,
}

impl Web {
    fn handle(&self, mut req: Request) {
        let path = req.url().split(['?', '#']).next().unwrap_or("/").to_string();
        let method = req.method().clone();
        match (&method, path.as_str()) {
            (Method::Get, "/") | (Method::Get, "/index.html") => {
                return respond(req, 200, "text/html; charset=utf-8", INDEX.as_bytes().to_vec(), false)
            }
            (Method::Get, "/app.js") => {
                return respond(req, 200, "text/javascript; charset=utf-8", APP.as_bytes().to_vec(), false)
            }
            // Never cached, so a new Haze's worker replaces the old one.
            (Method::Get, "/sw.js") => {
                return respond(req, 200, "text/javascript; charset=utf-8", SW.as_bytes().to_vec(), false)
            }
            (Method::Get, "/manifest.webmanifest") => {
                return respond(req, 200, "application/manifest+json", MANIFEST.as_bytes().to_vec(), true)
            }
            (Method::Get, "/icon-256.png") => return respond(req, 200, "image/png", ICON_256.to_vec(), true),
            (Method::Get, "/icon-512.png") => return respond(req, 200, "image/png", ICON_512.to_vec(), true),
            _ => {}
        }
        if !path.starts_with("/api/") {
            return json_reply(req, 404, json!({"error": "not found"}));
        }
        let mut body = String::new();
        let _ = req.as_reader().take(256 * 1024).read_to_string(&mut body);
        if (method.clone(), path.as_str()) == (Method::Post, "/api/pair") {
            let (status, reply) = self.pair(&body);
            return json_reply(req, status, reply);
        }
        let token = req
            .headers()
            .iter()
            .find(|h| h.field.equiv("Authorization"))
            .and_then(|h| h.value.as_str().strip_prefix("Bearer ").map(str::to_string));
        let Some(device) = token.and_then(|t| self.device(&t)) else {
            return json_reply(req, 401, json!({"error": "This device is not paired with Haze."}));
        };
        self.saw(&device);
        let (status, reply) = match (method, path.as_str()) {
            (Method::Get, "/api/state") => {
                *self.polled.lock() = Some(std::time::Instant::now());
                (200, self.state())
            }
            (Method::Post, "/api/act") => self.act(&body),
            (Method::Post, "/api/subscribe") => self.subscribe(&device, &body),
            (Method::Get, "/api/screen") => self.screen(req.url()),
            (Method::Post, "/api/unpair") => match super::update(|c| c.web.devices.retain(|d| d.id != device.id)) {
                Ok(c) => {
                    self.bridge.reload_config(c);
                    (200, json!({}))
                }
                Err(e) => (500, json!({"error": e.to_string()})),
            },
            _ => (404, json!({"error": "not found"})),
        };
        json_reply(req, status, reply)
    }

    fn device(&self, token: &str) -> Option<Device> {
        let hash = token_hash(token);
        self.bridge.config().web.devices.into_iter().find(|d| d.token_hash == hash)
    }

    /// Notes when a device was last seen, at most hourly (it is a file write).
    fn saw(&self, device: &Device) {
        let now = now_ms();
        let mut seen = self.seen.lock();
        let last = seen.get(&device.id).copied().unwrap_or(device.last_seen);
        if now.saturating_sub(last) < 3_600_000 {
            return;
        }
        seen.insert(device.id.clone(), now);
        let id = device.id.clone();
        let _ = super::update(|c| {
            if let Some(d) = c.web.devices.iter_mut().find(|d| d.id == id) {
                d.last_seen = now;
            }
        });
    }

    fn pair(&self, body: &str) -> (u16, Value) {
        let Ok(body) = serde_json::from_str::<PairBody>(body) else {
            return (400, json!({"error": "bad request"}));
        };
        let code = body.code.trim().to_uppercase().replace([' ', '-'], "");
        let config = match super::load() {
            Ok(c) => c,
            Err(e) => return (500, json!({"error": e.to_string()})),
        };
        let valid = config.web.pair_expires > now_ms();
        let matches = valid && config.web.pair_code.as_deref() == Some(code.as_str());
        if !matches {
            let mut failed = self.failed_pairs.lock();
            *failed += 1;
            if *failed >= PAIR_TRIES {
                *failed = 0;
                let _ = super::update(|c| c.web.pair_code = None);
                return (403, json!({"error": "Too many wrong codes. Make a new one in Haze's settings."}));
            }
            return (403, json!({"error": "That code is wrong or has expired. Make a new one in Haze's settings (Remote)."}));
        }
        *self.failed_pairs.lock() = 0;
        let token = new_token();
        let name = Some(cut(body.name.trim(), 60)).filter(|n| !n.is_empty()).unwrap_or_else(|| "Phone".into());
        let device = Device {
            id: uuid::Uuid::new_v4().simple().to_string()[..12].to_string(),
            name,
            token_hash: token_hash(&token),
            created: now_ms(),
            last_seen: now_ms(),
            push: None,
        };
        match super::update(|c| {
            c.web.devices.push(device.clone());
            c.web.pair_code = None;
            c.web.pair_expires = 0;
        }) {
            Ok(c) => {
                self.bridge.reload_config(c);
                (200, json!({"token": token, "device": device.id}))
            }
            Err(e) => (500, json!({"error": e.to_string()})),
        }
    }

    fn state(&self) -> Value {
        let config = self.bridge.config();
        let status = self.bridge.status();
        let mut latest = std::collections::HashSet::new();
        let items: Vec<Value> = self
            .bridge
            .recent_items()
            .into_iter()
            .rev()
            .take(40)
            .map(|mut i| {
                let pending = i.kind == Kind::Approval && i.outcome.is_none() && self.bridge.is_pending(&i.id);
                // Only a terminal's latest notice offers keys or a reply.
                let latest = i.terminal.clone().is_some_and(|t| latest.insert(t));
                let state = || i.terminal.as_deref().and_then(|t| self.bridge.agent_state(t));
                let live = match i.kind {
                    Kind::Approval => pending,
                    Kind::Waiting => latest && i.outcome.is_none() && state().as_deref() == Some("waiting"),
                    Kind::Done => latest && state().is_some(),
                };
                // The app shows a screen only while it is live: no need to send the rest.
                if !live {
                    i.screen = None;
                }
                let mut v = serde_json::to_value(&i).unwrap_or_default();
                v["agentName"] = agent_name(&i.agent).into();
                v["pending"] = pending.into();
                v["live"] = live.into();
                v
            })
            .collect();
        let agents: Vec<Value> = self
            .bridge
            .agent_list()
            .into_iter()
            .map(|(terminal, status, place)| {
                json!({
                    "terminal": terminal,
                    "agent": status.agent,
                    "agentName": agent_name(&status.agent),
                    "state": status.state,
                    "message": status.message,
                    "at": status.at,
                    "place": place,
                })
            })
            .collect();
        json!({
            "active": status.active,
            "away": config.away,
            "when": config.when,
            "details": config.details,
            "vapidKey": config.web.vapid_public,
            "version": status.version,
            "items": items,
            "agents": agents,
            "keys": super::bridge::KEYS.iter().map(|(n, l, _)| json!({"name": n, "label": l})).collect::<Vec<_>>(),
        })
    }

    fn act(&self, body: &str) -> (u16, Value) {
        let Ok(b) = serde_json::from_str::<ActBody>(body) else {
            return (400, json!({"error": "bad request"}));
        };
        let action = match b.action.as_str() {
            "allow" => Action::Allow(b.id),
            "deny" => Action::Deny(b.id, b.message.filter(|m| !m.trim().is_empty())),
            "keys" => match super::bridge::key_bytes(&b.key) {
                Some(bytes) if !b.terminal.is_empty() => Action::KeysTo(b.terminal, bytes.into()),
                Some(bytes) => Action::Keys(b.id, bytes.into()),
                None => return (400, json!({"error": "unknown key"})),
            },
            "text" if b.text.trim().is_empty() => return (400, json!({"error": "nothing to type"})),
            "text" if !b.terminal.is_empty() => Action::TextTo(b.terminal, b.text),
            "text" => Action::Text(b.id, b.text),
            "away" => Action::Away(b.on),
            _ => return (400, json!({"error": "unknown action"})),
        };
        match self.bridge.act(action) {
            Ok(t) => (200, json!({"ok": t})),
            Err(t) => (409, json!({"error": t})),
        }
    }

    fn subscribe(&self, device: &Device, body: &str) -> (u16, Value) {
        let Ok(b) = serde_json::from_str::<SubscribeBody>(body) else {
            return (400, json!({"error": "bad request"}));
        };
        if !b.endpoint.starts_with("https://") {
            return (400, json!({"error": "bad endpoint"}));
        }
        let sub = Subscription { endpoint: b.endpoint, p256dh: b.keys.p256dh, auth: b.keys.auth };
        // Checked now, rather than failing at the first real push.
        if let Err(e) = webpush::encrypt(&sub, b"{}") {
            return (400, json!({"error": e.to_string()}));
        }
        let id = device.id.clone();
        match super::update(|c| {
            if let Some(d) = c.web.devices.iter_mut().find(|d| d.id == id) {
                d.push = Some(sub.clone());
            }
        }) {
            Ok(c) => {
                self.bridge.reload_config(c);
                (200, json!({}))
            }
            Err(e) => (500, json!({"error": e.to_string()})),
        }
    }

    fn screen(&self, url: &str) -> (u16, Value) {
        let terminal = url
            .split_once('?')
            .map(|(_, q)| q)
            .unwrap_or("")
            .split('&')
            .find_map(|kv| kv.strip_prefix("terminal="))
            .unwrap_or("")
            .to_string();
        if !self.bridge.config().details {
            return (403, json!({"error": "Terminal output is not sent (Settings → Remote)."}));
        }
        if self.bridge.agent_state(&terminal).is_none() {
            return (404, json!({"error": "No agent in that terminal."}));
        }
        (200, json!({"screen": self.bridge.screen(&terminal, 60).unwrap_or_default()}))
    }

    fn notification(item: &Item) -> Value {
        let agent = agent_name(&item.agent);
        let title = match item.kind {
            Kind::Approval => format!("{agent} asks to use {}", item.tool.as_deref().unwrap_or("a tool")),
            Kind::Waiting => format!("{agent} needs you"),
            Kind::Done if item.error => format!("{agent} stopped"),
            Kind::Done => format!("{agent} finished"),
        };
        let body = [Some(item.place.clone()), item.detail.clone(), item.message.clone()]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        json!({
            "id": item.id,
            "kind": item.kind,
            "title": title,
            "body": cut(&body, 300),
        })
    }
}

impl Channel for Web {
    /// In the background: push services can be slow, and Telegram should not wait.
    /// Taken when a device gets notifications (whether the push arrives is
    /// known later) or has the app open, which lists it.
    fn post(&self, item: &Item) -> bool {
        let config = self.bridge.config();
        let push = config.web.devices.iter().any(|d| d.push.is_some()) && !config.web.vapid_private.is_empty();
        let open = self.polled.lock().is_some_and(|t| t.elapsed() < OPEN_WITHIN);
        if !push && !open {
            return false;
        }
        let payload = Web::notification(item).to_string();
        let urgent = item.kind != Kind::Done;
        let bridge = self.bridge.clone();
        let agent = self.push.clone();
        thread::spawn(move || push_all(&bridge, &agent, &payload, urgent));
        true
    }

    /// The app shows outcomes from `/api/state`; a push for each would wake
    /// the phone for nothing (and iOS shows every push).
    fn settle(&self, _item: &Item) {}
}

fn push_all(bridge: &Bridge, agent: &ureq::Agent, payload: &str, urgent: bool) {
    let config = bridge.config();
    let vapid = (config.web.vapid_private.as_str(), config.web.vapid_public.as_str());
    if vapid.0.is_empty() {
        return;
    }
    let mut gone = Vec::new();
    for d in config.web.devices.iter() {
        let Some(sub) = &d.push else { continue };
        match webpush::send(agent, vapid, sub, payload.as_bytes(), urgent) {
            Ok(Sent::Ok) => {}
            Ok(Sent::Gone) => gone.push(d.id.clone()),
            Err(e) => bridge.error(format!("{}: {e}", d.name)),
        }
    }
    if !gone.is_empty() {
        if let Ok(c) = super::update(|c| {
            for d in c.web.devices.iter_mut().filter(|d| gone.contains(&d.id)) {
                d.push = None;
            }
        }) {
            bridge.reload_config(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_hashed() {
        let t = new_token();
        assert_eq!(t.len(), 64);
        assert_eq!(token_hash(&t).len(), 64);
        assert_ne!(token_hash(&t), t);
        assert_eq!(token_hash("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}

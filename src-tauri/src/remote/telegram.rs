//! The few Telegram Bot API calls the bridge makes. Updates are fetched by
//! long polling, so the computer needs no open port or public address.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};

/// How long one `getUpdates` waits for something to happen.
pub const POLL_SECS: u64 = 25;

pub struct Api {
    base: String,
    agent: ureq::Agent,
}

#[derive(Debug, Deserialize)]
struct Answer<T> {
    ok: bool,
    result: Option<T>,
    description: Option<String>,
    error_code: Option<u16>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Update {
    pub update_id: i64,
    pub message: Option<Message>,
    pub callback_query: Option<CallbackQuery>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Message {
    pub message_id: i64,
    pub chat: Chat,
    pub from: Option<User>,
    pub text: Option<String>,
    pub reply_to_message: Option<Box<Message>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Chat {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct User {
    pub id: i64,
    pub username: Option<String>,
    pub first_name: Option<String>,
}

impl User {
    pub fn label(&self) -> String {
        self.username
            .as_ref()
            .map(|u| format!("@{u}"))
            .or_else(|| self.first_name.clone())
            .unwrap_or_else(|| self.id.to_string())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CallbackQuery {
    pub id: String,
    pub from: User,
    pub message: Option<Message>,
    pub data: Option<String>,
}

/// A row of inline buttons: (label, callback data).
pub type Row = Vec<(String, String)>;

fn keyboard(rows: &[Row]) -> Value {
    json!({
        "inline_keyboard": rows
            .iter()
            .map(|r| r.iter().map(|(text, data)| json!({"text": text, "callback_data": data})).collect::<Vec<_>>())
            .collect::<Vec<_>>()
    })
}

impl Api {
    pub fn new(token: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(POLL_SECS + 15)))
            .user_agent("Haze")
            .build()
            .into();
        // Tests point it at a stand-in server.
        let api = std::env::var("HAZE_TELEGRAM_API").unwrap_or_else(|_| "https://api.telegram.org".into());
        Self {
            base: format!("{}/bot{token}", api.trim_end_matches('/')),
            agent,
        }
    }

    fn call<T: for<'de> Deserialize<'de>>(&self, method: &str, body: Value) -> Result<T> {
        let mut resp = self
            .agent
            .post(&format!("{}/{method}", self.base))
            .send_json(&body)
            // The URL holds the token: never let it reach an error message.
            .map_err(|e| anyhow!("cannot reach Telegram ({})", short_error(&e)))?;
        let answer: Answer<T> = resp
            .body_mut()
            .read_json()
            .map_err(|_| anyhow!("Telegram answered HTTP {}", resp.status().as_u16()))?;
        if !answer.ok {
            let text = answer.description.unwrap_or_default();
            match answer.error_code {
                Some(401) | Some(404) => bail!("Telegram rejected the bot token"),
                _ => bail!("Telegram: {text}"),
            }
        }
        answer.result.context("Telegram sent no result")
    }

    /// The bot's @name; fails for a bad token.
    pub fn get_me(&self) -> Result<String> {
        #[derive(Deserialize)]
        struct Me {
            username: Option<String>,
        }
        let me: Me = self.call("getMe", json!({}))?;
        me.username.context("the bot has no username")
    }

    pub fn get_updates(&self, offset: i64, timeout: u64) -> Result<Vec<Update>> {
        self.call(
            "getUpdates",
            json!({
                "offset": offset,
                "timeout": timeout,
                "allowed_updates": ["message", "callback_query"],
            }),
        )
    }

    pub fn send_text(&self, chat: i64, text: &str) -> Result<i64> {
        self.send(chat, text, &[], None)
    }

    /// Sends HTML `text` with buttons; a `reply_to` message is quoted.
    /// Returns the new message's id.
    pub fn send(&self, chat: i64, html: &str, rows: &[Row], reply_to: Option<i64>) -> Result<i64> {
        let mut body = json!({
            "chat_id": chat,
            "text": html,
            "parse_mode": "HTML",
            "link_preview_options": {"is_disabled": true},
        });
        if !rows.is_empty() {
            body["reply_markup"] = keyboard(rows);
        }
        if let Some(id) = reply_to {
            body["reply_parameters"] = json!({"message_id": id, "allow_sending_without_reply": true});
        }
        let msg: Message = self.call("sendMessage", body)?;
        Ok(msg.message_id)
    }

    /// Asks for a reply to this message (the phone opens the keyboard on it).
    pub fn ask_reply(&self, chat: i64, html: &str, placeholder: &str) -> Result<i64> {
        let msg: Message = self.call(
            "sendMessage",
            json!({
                "chat_id": chat,
                "text": html,
                "parse_mode": "HTML",
                "reply_markup": {"force_reply": true, "input_field_placeholder": placeholder},
            }),
        )?;
        Ok(msg.message_id)
    }

    /// Replaces a message's text and buttons (none removes them).
    pub fn edit(&self, chat: i64, message: i64, html: &str, rows: &[Row]) -> Result<()> {
        let _: Value = self.call(
            "editMessageText",
            json!({
                "chat_id": chat,
                "message_id": message,
                "text": html,
                "parse_mode": "HTML",
                "link_preview_options": {"is_disabled": true},
                "reply_markup": keyboard(rows),
            }),
        )?;
        Ok(())
    }

    /// Stops the button's spinner, with a short toast.
    pub fn answer_callback(&self, id: &str, text: &str) {
        let _: Result<Value> = self.call("answerCallbackQuery", json!({"callback_query_id": id, "text": text}));
    }
}

/// An HTTP error without the request URL (it holds the token).
fn short_error(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Timeout(_) => "timed out".into(),
        ureq::Error::Io(io) => io.kind().to_string(),
        ureq::Error::HostNotFound => "no network".into(),
        _ => "network error".into(),
    }
}

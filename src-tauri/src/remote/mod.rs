//! Remote approval: when an agent asks for permission (or needs you, or
//! finishes) while you are away from the computer, it is sent to your phone,
//! where you allow or deny it, press a key or type a reply.
//!
//! A detached "bridge" process (the Haze executable started with
//! `--remote-bridge`, like the PTY host) owns the connections to the phone and
//! survives Haze restarts. Agents' `PermissionRequest` hooks ask it over a
//! local socket and wait for the answer; it also follows the PTY host's agent
//! states to tell you when an agent waits or is done. Nothing is sent unless
//! remote approval is turned on and a phone is paired, and, unless set to
//! always, only while you are away (idle for a while, or said so).
//!
//! Settings live in `~/.haze/remote.json` (readable by you only): the bridge
//! runs without a window, and a keychain entry would ask for access again
//! after each update of the ad-hoc signed app.

pub mod bridge;
mod idle;
mod telegram;
mod text;
mod web;
mod webpush;

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use interprocess::local_socket::{prelude::*, ListenerOptions, Name, Stream};
use serde::{Deserialize, Serialize};

pub const BRIDGE_FLAG: &str = "--remote-bridge";

/// Bumped when the bridge's socket protocol changes incompatibly.
const BRIDGE_PROTOCOL: u32 = 1;

/// Longest an agent may wait for your answer: the `PermissionRequest` hooks
/// are installed with a timeout a little above it (`APPROVAL_HOOK_TIMEOUT`).
pub const MAX_WAIT_MINUTES: u32 = 55;
/// Seconds, for the `PermissionRequest` hook entries of Claude Code and Codex.
pub const APPROVAL_HOOK_TIMEOUT: u64 = 3600;

// ---------------------------------------------------------------- settings

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum When {
    /// While you are idle at the computer, or said you are away.
    #[default]
    Away,
    /// Every time: the terminal does not ask until the phone answers or the
    /// wait runs out.
    Always,
}

/// What "away" means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Presence {
    /// No keyboard or mouse input on the computer, in any app.
    #[default]
    Computer,
    /// Not using Haze: another app is in front (or Haze is closed), or no input at all.
    Haze,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct TelegramConfig {
    pub token: String,
    /// The bot's @name, from the token.
    pub bot: Option<String>,
    /// The chat paired with `/start <code>`; only it is listened to.
    pub chat_id: Option<i64>,
    /// Who paired, for the settings page.
    pub user: Option<String>,
    /// Waits for `/start <code>` while not paired.
    pub pair_code: Option<String>,
}

/// A phone or browser paired with the web app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// SHA-256 of its token (hex); the token itself stays on the device.
    pub token_hash: String,
    pub created: u64,
    pub last_seen: u64,
    /// Where to push to, once it allowed notifications.
    pub push: Option<webpush::Subscription>,
}

/// The web app the bridge serves (for Tailscale, or another HTTPS proxy, to
/// put on an address the phone reaches).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebConfig {
    pub enabled: bool,
    /// On 127.0.0.1 only.
    pub port: u16,
    /// The HTTPS address the phone opens (`https://<machine>.<tailnet>.ts.net`).
    pub url: Option<String>,
    /// VAPID key pair (base64url PKCS#8 and public key), made once.
    pub vapid_private: String,
    pub vapid_public: String,
    /// Typed or scanned on the phone to pair it, until it expires.
    pub pair_code: Option<String>,
    pub pair_expires: u64,
    pub devices: Vec<Device>,
}

pub const DEFAULT_WEB_PORT: u16 = 47621;

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_WEB_PORT,
            url: None,
            vapid_private: String::new(),
            vapid_public: String::new(),
            pair_code: None,
            pair_expires: 0,
            devices: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub enabled: bool,
    pub when: When,
    /// What counts as away.
    pub presence: Presence,
    /// Idle (or out of Haze) this long counts as away.
    pub idle_minutes: u32,
    /// An unanswered request goes back to the terminal after this long.
    pub wait_minutes: u32,
    /// Also tell when an agent finishes its turn (while away).
    pub notify_done: bool,
    /// Send commands, file names and the end of the terminal; off sends only
    /// which agent needs you.
    pub details: bool,
    /// Said away (`/away`, or the settings page) until back.
    pub away: bool,
    /// When `away` was set (ms): activity at the computer a minute later ends it.
    pub away_since: u64,
    pub telegram: TelegramConfig,
    pub web: WebConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            when: When::Away,
            presence: Presence::Computer,
            idle_minutes: 5,
            wait_minutes: 30,
            notify_done: true,
            details: true,
            away: false,
            away_since: 0,
            telegram: TelegramConfig::default(),
            web: WebConfig::default(),
        }
    }
}

impl Config {
    pub fn telegram_ready(&self) -> bool {
        self.telegram.chat_id.is_some() && !self.telegram.token.is_empty()
    }

    pub fn web_ready(&self) -> bool {
        self.web.enabled && !self.web.devices.is_empty()
    }

    /// Turned on, with somewhere to send to.
    pub fn ready(&self) -> bool {
        self.enabled && (self.telegram_ready() || self.web_ready())
    }

    /// The bridge has something to do: a bot to listen to (to pair, at
    /// least) or a web app to serve.
    pub fn wants_bridge(&self) -> bool {
        self.enabled && (!self.telegram.token.is_empty() || self.web.enabled)
    }

    pub fn wait(&self) -> Duration {
        Duration::from_secs(u64::from(self.wait_minutes.clamp(1, MAX_WAIT_MINUTES)) * 60)
    }

    pub fn idle_limit(&self) -> Duration {
        Duration::from_secs(u64::from(self.idle_minutes.max(1)) * 60)
    }
}

fn config_path() -> Result<PathBuf> {
    Ok(dirs::home_dir()
        .context("no home directory")?
        .join(".haze")
        .join("remote.json"))
}

pub fn load() -> Result<Config> {
    let path = config_path()?;
    match std::fs::read_to_string(&path) {
        Ok(text) if !text.trim().is_empty() => {
            serde_json::from_str(&text).with_context(|| format!("{} is not valid", path.display()))
        }
        Ok(_) => Ok(Config::default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e.into()),
    }
}

pub fn save(config: &Config) -> Result<()> {
    let path = config_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(config)?;
    // Written next to it and renamed, so the bridge never reads half a file;
    // created readable by the user only, as it holds the bot token.
    let tmp = path.with_extension("json.tmp");
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(text.as_bytes())?;
    }
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// Reads, changes and writes the settings while holding a lock: Haze and the
/// bridge both write them (pairing, presence, settings).
pub fn update(f: impl FnOnce(&mut Config)) -> Result<Config> {
    let path = config_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("json.lock"))?;
    lock.lock()?;
    let mut config = load()?;
    f(&mut config);
    save(&config)?;
    Ok(config)
}

// ---------------------------------------------------------------- bridge socket

/// One JSON document per line, each way.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum BridgeRequest {
    /// From a `PermissionRequest` hook; answered once decided (or not).
    Ask {
        agent: String,
        terminal: Option<String>,
        tool: String,
        #[serde(default)]
        input: serde_json::Value,
        cwd: Option<String>,
    },
    /// From a hook: what a question or plan the agent shows asks (answered
    /// with keys, so the phone can show it). Not answered.
    Note {
        agent: String,
        terminal: String,
        tool: String,
        #[serde(default)]
        input: serde_json::Value,
    },
    Status,
    Quit,
    /// From the Haze window: whether it is in front. The connection stays
    /// open and carries every change; closing it (Haze quit) means not.
    Presence { active: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    pub allow: bool,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct BridgeStatus {
    pub version: String,
    pub pid: u32,
    /// When its executable was built (modified, ms): a rebuild or an update
    /// with the same version replaces it too.
    #[serde(default)]
    pub exe_stamp: Option<u64>,
    /// Seconds since Haze was last in front (0: it is); `None` before Haze
    /// reported.
    #[serde(default)]
    pub out_of_haze_secs: Option<u64>,
    /// Requests would go to the phone now.
    pub active: bool,
    /// Seconds since the last keyboard or mouse input; `None` where unknown.
    pub idle_secs: Option<u64>,
    pub pending: usize,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum BridgeReply {
    /// `None`: not decided here; the agent asks in the terminal.
    Decision { decision: Option<Decision> },
    Status { status: BridgeStatus },
    Ok,
}

fn socket_name() -> std::io::Result<Name<'static>> {
    #[cfg(windows)]
    {
        use interprocess::local_socket::{GenericNamespaced, ToNsName};
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
        format!("haze-remote-v{BRIDGE_PROTOCOL}-{user}").to_ns_name::<GenericNamespaced>()
    }
    #[cfg(not(windows))]
    {
        use interprocess::local_socket::{GenericFilePath, ToFsName};
        socket_path()?.to_fs_name::<GenericFilePath>()
    }
}

#[cfg(not(windows))]
fn socket_path() -> std::io::Result<PathBuf> {
    // The PTY host's private folder.
    let pty = crate::pty::socket_path()?;
    Ok(pty.with_file_name(format!("remote-v{BRIDGE_PROTOCOL}.sock")))
}

pub(crate) fn listen() -> Result<Option<interprocess::local_socket::Listener>> {
    let name = socket_name()?;
    // Another live bridge owns the socket.
    if Stream::connect(name.clone()).is_ok() {
        return Ok(None);
    }
    Ok(Some(
        ListenerOptions::new()
            .name(name)
            .try_overwrite(true)
            .create_sync()
            .context("binding the remote bridge socket")?,
    ))
}

pub(crate) fn remove_socket() {
    #[cfg(not(windows))]
    if let Ok(path) = socket_path() {
        let _ = std::fs::remove_file(path);
    }
}

fn connect() -> Option<Stream> {
    Stream::connect(socket_name().ok()?).ok()
}

fn connect_or_spawn() -> Result<Stream> {
    if let Some(s) = connect() {
        return Ok(s);
    }
    spawn_bridge()?;
    for _ in 0..300 {
        std::thread::sleep(Duration::from_millis(10));
        if let Some(s) = connect() {
            return Ok(s);
        }
    }
    bail!("the remote bridge did not start")
}

fn spawn_bridge() -> Result<()> {
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(BRIDGE_FLAG)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own session: it must not die with the agent that started it.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    cmd.spawn().context("starting the remote bridge")?;
    Ok(())
}

fn exchange(stream: Stream, req: &BridgeRequest) -> Result<BridgeReply> {
    let mut line = serde_json::to_string(req)?;
    line.push('\n');
    (&stream).write_all(line.as_bytes())?;
    let mut reader = BufReader::new(&stream);
    let mut answer = String::new();
    if reader.read_line(&mut answer)? == 0 {
        bail!("the remote bridge closed the connection");
    }
    Ok(serde_json::from_str(answer.trim())?)
}

/// Tools whose dialog is more than yes or no (questions, a plan to approve):
/// they are answered on the phone by keys and replies typed into the
/// terminal, not by a decision.
fn decided_in_terminal(tool: &str) -> bool {
    matches!(tool, "AskUserQuestion" | "ExitPlanMode")
}

/// From a `PermissionRequest` hook: asks the phone when remote approval is on
/// and you are away, and waits for the answer. `None` lets the agent ask in
/// the terminal as usual.
pub fn ask(agent: &str, payload: &serde_json::Value, terminal: Option<&str>) -> Option<Decision> {
    let config = load().ok()?;
    if !config.ready() {
        return None;
    }
    let tool = payload.get("tool_name").and_then(|t| t.as_str()).unwrap_or("").to_string();
    if tool.is_empty() {
        return None;
    }
    if decided_in_terminal(&tool) {
        // Answered in the terminal (with keys from the phone): the phone only
        // needs to know what it asks.
        if let (Some(terminal), Ok(stream)) = (terminal, connect_or_spawn()) {
            let note = BridgeRequest::Note {
                agent: agent.to_string(),
                terminal: terminal.to_string(),
                tool,
                input: payload.get("tool_input").cloned().unwrap_or(serde_json::Value::Null),
            };
            let _ = exchange(stream, &note);
        }
        return None;
    }
    let req = BridgeRequest::Ask {
        agent: agent.to_string(),
        terminal: terminal.map(str::to_string),
        tool,
        input: payload.get("tool_input").cloned().unwrap_or(serde_json::Value::Null),
        cwd: payload.get("cwd").and_then(|c| c.as_str()).map(str::to_string),
    };
    match exchange(connect_or_spawn().ok()?, &req).ok()? {
        BridgeReply::Decision { decision } => decision,
        _ => None,
    }
}

/// What a `PermissionRequest` hook prints for a decision (Claude Code and
/// Codex read the same shape).
pub fn decision_output(decision: &Decision) -> serde_json::Value {
    let mut d = serde_json::json!({ "behavior": if decision.allow { "allow" } else { "deny" } });
    if !decision.allow {
        let message = decision
            .message
            .clone()
            .filter(|m| !m.trim().is_empty())
            .map(|m| format!("Denied from the phone: {m}"))
            .unwrap_or_else(|| "Denied from the phone.".into());
        d["message"] = message.into();
    }
    serde_json::json!({
        "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": d }
    })
}

// ---------------------------------------------------------------- for the UI

/// When the running executable's file was last written, in ms.
pub(crate) fn exe_stamp() -> Option<u64> {
    let modified = std::fs::metadata(std::env::current_exe().ok()?).ok()?.modified().ok()?;
    Some(modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64)
}

pub fn bridge_status() -> Option<BridgeStatus> {
    match exchange(connect()?, &BridgeRequest::Status).ok()? {
        BridgeReply::Status { status } => Some(status),
        _ => None,
    }
}

fn quit_bridge() {
    if let Some(s) = connect() {
        let _ = exchange(s, &BridgeRequest::Quit);
        // Wait for its socket to go, so the next one can bind it.
        for _ in 0..100 {
            if connect().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Starts the bridge when remote approval is on and a bot token is set, after
/// stopping one from another Haze version; `restart` also stops a current one
/// (its settings changed).
pub fn ensure(restart: bool) -> Result<Option<BridgeStatus>> {
    let config = load()?;
    let wanted = config.wants_bridge();
    let running = bridge_status();
    let outdated = running.as_ref().is_some_and(|s| {
        s.version != env!("CARGO_PKG_VERSION") || s.exe_stamp.is_none() || s.exe_stamp != exe_stamp()
    });
    if running.is_some() && (restart || outdated || !wanted) {
        quit_bridge();
    } else if running.is_some() {
        return Ok(running);
    }
    if !wanted {
        return Ok(None);
    }
    drop(connect_or_spawn()?);
    Ok(bridge_status())
}

// ---------------------------------------------------------------- Haze in front

static FOCUS: std::sync::Mutex<Option<std::sync::mpsc::Sender<bool>>> = std::sync::Mutex::new(None);

/// From the Haze window process: Haze came to the front (or left it). A
/// thread keeps a connection to the bridge, when one runs, and tells it.
pub fn report_focus(active: bool) {
    let mut slot = FOCUS.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || keep_reporting(rx));
        *slot = Some(tx);
    }
    if let Some(tx) = slot.as_ref() {
        let _ = tx.send(active);
    }
}

fn keep_reporting(rx: std::sync::mpsc::Receiver<bool>) {
    use std::sync::mpsc::RecvTimeoutError;
    let mut active = false;
    let mut conn: Option<Stream> = None;
    loop {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(a) => active = a,
            // Said again now and then: finds a bridge that started since.
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        // Latest state only.
        while let Ok(a) = rx.try_recv() {
            active = a;
        }
        if conn.is_none() {
            conn = connect();
        }
        let line = format!("{}\n", serde_json::json!({"t": "presence", "active": active}));
        if let Some(c) = conn.as_ref() {
            if (&*c).write_all(line.as_bytes()).is_err() {
                // The bridge restarted: tell the new one at once, if there is one.
                conn = connect();
                if let Some(c) = conn.as_ref() {
                    if (&*c).write_all(line.as_bytes()).is_err() {
                        conn = None;
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- settings page

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub enabled: bool,
    pub when: When,
    pub presence: Presence,
    pub idle_minutes: u32,
    pub wait_minutes: u32,
    pub notify_done: bool,
    pub details: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RemoteState {
    pub settings: Settings,
    pub away: bool,
    pub token_set: bool,
    pub bot: Option<String>,
    pub paired_user: Option<String>,
    pub paired: bool,
    /// `https://t.me/<bot>?start=<code>`, while waiting to be paired.
    pub pair_link: Option<String>,
    pub pair_code: Option<String>,
    pub web: WebState,
    pub bridge: Option<BridgeStatus>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub created: u64,
    pub last_seen: u64,
    pub push: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WebState {
    pub enabled: bool,
    pub port: u16,
    pub url: Option<String>,
    pub devices: Vec<DeviceInfo>,
    /// While a pairing code is valid: it, the link with it and its QR code (SVG).
    pub pair_code: Option<String>,
    pub pair_link: Option<String>,
    pub pair_qr: Option<String>,
    /// Where Tailscale's command line is, if installed.
    pub tailscale: bool,
}

fn web_state(web: &WebConfig) -> WebState {
    let code = web.pair_code.clone().filter(|_| web.pair_expires > crate::pty::now_ms());
    let pair_link = match (&web.url, &code) {
        (Some(url), Some(code)) => Some(format!("{}/#pair={code}", url.trim_end_matches('/'))),
        _ => None,
    };
    WebState {
        enabled: web.enabled,
        port: web.port,
        url: web.url.clone(),
        devices: web
            .devices
            .iter()
            .map(|d| DeviceInfo {
                id: d.id.clone(),
                name: d.name.clone(),
                created: d.created,
                last_seen: d.last_seen,
                push: d.push.is_some(),
            })
            .collect(),
        pair_qr: pair_link.as_deref().and_then(qr_svg),
        pair_link,
        pair_code: code,
        tailscale: tailscale_exe().is_some(),
    }
}

fn qr_svg(text: &str) -> Option<String> {
    use qrcode::render::svg;
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    Some(
        code.render::<svg::Color>()
            .min_dimensions(200, 200)
            .quiet_zone(true)
            .build(),
    )
}

fn state_of(config: &Config, bridge: Option<BridgeStatus>) -> RemoteState {
    let tg = &config.telegram;
    let pair_link = match (&tg.bot, &tg.pair_code) {
        (Some(bot), Some(code)) if tg.chat_id.is_none() => Some(format!("https://t.me/{bot}?start={code}")),
        _ => None,
    };
    RemoteState {
        settings: Settings {
            enabled: config.enabled,
            when: config.when,
            presence: config.presence,
            idle_minutes: config.idle_minutes,
            wait_minutes: config.wait_minutes,
            notify_done: config.notify_done,
            details: config.details,
        },
        away: config.away,
        token_set: !tg.token.is_empty(),
        bot: tg.bot.clone(),
        paired_user: tg.user.clone(),
        paired: tg.chat_id.is_some(),
        pair_link,
        pair_code: tg.pair_code.clone().filter(|_| tg.chat_id.is_none()),
        web: web_state(&config.web),
        bridge,
    }
}

pub fn state() -> Result<RemoteState> {
    Ok(state_of(&load()?, bridge_status()))
}

pub fn set_settings(s: Settings) -> Result<RemoteState> {
    let config = update(|c| {
        c.enabled = s.enabled;
        c.when = s.when;
        c.presence = s.presence;
        c.idle_minutes = s.idle_minutes.clamp(1, 240);
        c.wait_minutes = s.wait_minutes.clamp(1, MAX_WAIT_MINUTES);
        c.notify_done = s.notify_done;
        c.details = s.details;
    })?;
    // The bridge rereads them; only turning it on or off starts or stops it.
    let bridge = ensure(false)?;
    Ok(state_of(&config, bridge))
}

pub fn set_away(on: bool) -> Result<RemoteState> {
    let config = update(|c| {
        c.away = on;
        c.away_since = if on { crate::pty::now_ms() } else { 0 };
    })?;
    Ok(state_of(&config, bridge_status()))
}

fn new_pair_code() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..10].to_string()
}

/// Checks the token with Telegram, keeps it and waits to be paired again.
pub fn set_telegram_token(token: &str) -> Result<RemoteState> {
    let token = token.trim();
    if token.is_empty() {
        bail!("enter the bot token from @BotFather");
    }
    let bot = telegram::Api::new(token).get_me()?;
    let config = update(|c| {
        c.telegram = TelegramConfig {
            token: token.to_string(),
            bot: Some(bot),
            chat_id: None,
            user: None,
            pair_code: Some(new_pair_code()),
        };
        c.enabled = true;
    })?;
    let bridge = ensure(true)?;
    Ok(state_of(&config, bridge))
}

/// Forgets the paired chat (and the token with `forget_bot`).
pub fn unpair(forget_bot: bool) -> Result<RemoteState> {
    let config = update(|c| {
        if forget_bot {
            c.telegram = TelegramConfig::default();
            c.enabled = false;
        } else {
            c.telegram.chat_id = None;
            c.telegram.user = None;
            c.telegram.pair_code = Some(new_pair_code());
        }
    })?;
    let bridge = ensure(true)?;
    Ok(state_of(&config, bridge))
}

pub fn send_test() -> Result<()> {
    let config = load()?;
    let chat = config.telegram.chat_id.context("no phone is paired yet")?;
    telegram::Api::new(&config.telegram.token).send_text(
        chat,
        "👋 Haze can reach you here. Agents that need you while you are away will show up in this chat.",
    )?;
    Ok(())
}

// ---------------------------------------------------------------- web app

/// Letters and digits that cannot be mistaken for one another when typed.
const CODE_CHARS: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

fn typeable_code(len: usize) -> String {
    let bytes = uuid::Uuid::new_v4().into_bytes();
    bytes
        .iter()
        .cycle()
        .take(len)
        .map(|b| CODE_CHARS[*b as usize % CODE_CHARS.len()] as char)
        .collect()
}

/// A pairing code lives this long.
const PAIR_FOR_MS: u64 = 10 * 60 * 1000;

pub fn web_set(enabled: bool, port: u16, url: Option<String>) -> Result<RemoteState> {
    let url = url
        .map(|u| u.trim().trim_end_matches('/').to_string())
        .filter(|u| !u.is_empty());
    if let Some(u) = &url {
        if !u.starts_with("https://") {
            bail!("the address must start with https:// (notifications need HTTPS)");
        }
    }
    let config = update(|c| {
        c.web.enabled = enabled;
        c.web.port = if port == 0 { DEFAULT_WEB_PORT } else { port };
        c.web.url = url;
        if enabled {
            c.enabled = true;
        }
    })?;
    let bridge = ensure(true)?;
    Ok(state_of(&config, bridge))
}

/// A new pairing code (and keys for push, the first time).
pub fn web_pair() -> Result<RemoteState> {
    let keys = if load()?.web.vapid_public.is_empty() {
        Some(webpush::new_vapid_key()?)
    } else {
        None
    };
    let config = update(|c| {
        if let Some((private, public)) = keys {
            c.web.vapid_private = private;
            c.web.vapid_public = public;
        }
        c.web.pair_code = Some(typeable_code(8));
        c.web.pair_expires = crate::pty::now_ms() + PAIR_FOR_MS;
    })?;
    Ok(state_of(&config, bridge_status()))
}

pub fn web_remove_device(id: &str) -> Result<RemoteState> {
    let config = update(|c| c.web.devices.retain(|d| d.id != id))?;
    Ok(state_of(&config, bridge_status()))
}

fn tailscale_exe() -> Option<PathBuf> {
    let name = if cfg!(windows) { "tailscale.exe" } else { "tailscale" };
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).map(|d| d.join(name)).collect::<Vec<_>>())
        .unwrap_or_default();
    let known = [
        PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale"),
        PathBuf::from("/opt/homebrew/bin/tailscale"),
        PathBuf::from("/usr/local/bin/tailscale"),
        PathBuf::from(r"C:\Program Files\Tailscale\tailscale.exe"),
    ];
    on_path.into_iter().chain(known).find(|p| p.is_file())
}

/// Runs the tailscale command line. It may stop to wait for something to be
/// turned on in the admin console (printing where): then that address is the
/// error, rather than waiting for ever.
fn tailscale(args: &[&str]) -> Result<String> {
    use std::io::Read;
    use std::process::Stdio;
    let exe = tailscale_exe().context("Tailscale is not installed")?;
    let mut child = std::process::Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("cannot run tailscale")?;
    let output = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let readers: Vec<_> = [
        child.stdout.take().map(|o| Box::new(o) as Box<dyn Read + Send>),
        child.stderr.take().map(|e| Box::new(e) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|mut pipe| {
        let output = output.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                output.lock().unwrap_or_else(|e| e.into_inner()).push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        })
    })
    .collect();
    let text = || output.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if let Some(link) = admin_link(&text()) {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "{} Turn it on at {link} , then press Set Up with Tailscale again.",
                first_line(&text())
            );
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("tailscale {} did not finish: {}", args.join(" "), text().trim());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    for r in readers {
        let _ = r.join();
    }
    let out = text();
    if !status.success() {
        if let Some(link) = admin_link(&out) {
            bail!("{} Turn it on at {link} , then try again.", first_line(&out));
        }
        bail!("tailscale {}: {}", args.join(" "), out.trim());
    }
    Ok(out)
}

/// An admin-console address the command asks you to visit.
fn admin_link(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|w| w.starts_with("https://login.tailscale.com/"))
        .map(str::to_string)
}

fn first_line(text: &str) -> String {
    text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string()
}

/// This machine's name on the tailnet, as `https://<name>`.
fn tailscale_url(status_json: &str) -> Result<String> {
    // Warnings may come before the document.
    let json = status_json.find('{').map_or(status_json, |i| &status_json[i..]);
    let status: serde_json::Value = serde_json::from_str(json).context("unexpected tailscale status")?;
    let name = status
        .pointer("/Self/DNSName")
        .and_then(|n| n.as_str())
        .map(|n| n.trim_end_matches('.'))
        .filter(|n| !n.is_empty())
        .context("Tailscale is not connected (no name for this machine)")?;
    Ok(format!("https://{name}"))
}

/// Serves the web app on this machine's tailnet address over HTTPS with
/// `tailscale serve` (in the background, kept across restarts).
pub fn web_tailscale() -> Result<RemoteState> {
    let config = load()?;
    let status = tailscale(&["status", "--json"])?;
    let url = tailscale_url(&status)?;
    let target = format!("http://127.0.0.1:{}", config.web.port);
    tailscale(&["serve", "--bg", "--https=443", &target])?;
    web_set(true, config.web.port, Some(url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_have_the_hook_shape() {
        let allow = decision_output(&Decision { allow: true, message: None });
        assert_eq!(
            allow,
            serde_json::json!({"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}})
        );
        let deny = decision_output(&Decision { allow: false, message: Some("use pnpm".into()) });
        assert_eq!(deny["hookSpecificOutput"]["decision"]["behavior"], "deny");
        assert_eq!(deny["hookSpecificOutput"]["decision"]["message"], "Denied from the phone: use pnpm");
    }

    #[test]
    fn old_settings_files_get_defaults() {
        let c: Config = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert!(c.enabled && c.notify_done && c.details);
        assert_eq!(c.idle_minutes, 5);
        assert_eq!(c.when, When::Away);
    }

    #[test]
    fn reads_the_tailnet_name() {
        let status = r#"{"Self":{"DNSName":"mac.tail1234.ts.net.","HostName":"mac"}}"#;
        assert_eq!(tailscale_url(status).unwrap(), "https://mac.tail1234.ts.net");
        assert!(tailscale_url(r#"{"Self":{"DNSName":""}}"#).is_err());
    }

    #[test]
    fn finds_the_admin_console_link() {
        let out = "\nServe is not enabled on your tailnet.\nTo enable, visit:\n\n         https://login.tailscale.com/f/serve?node=abc\n";
        assert_eq!(admin_link(out).as_deref(), Some("https://login.tailscale.com/f/serve?node=abc"));
        assert_eq!(first_line(out), "Serve is not enabled on your tailnet.");
        assert_eq!(admin_link("ok"), None);
    }

    #[test]
    fn codes_are_typeable() {
        let code = typeable_code(8);
        assert_eq!(code.len(), 8);
        assert!(code.bytes().all(|b| CODE_CHARS.contains(&b)));
    }

    #[test]
    fn ready_with_either_channel() {
        let mut c = Config { enabled: true, ..Config::default() };
        assert!(!c.ready());
        c.web.enabled = true;
        assert!(c.wants_bridge() && !c.ready());
        c.web.devices.push(Device::default());
        assert!(c.ready());
    }

    #[test]
    fn questions_are_left_to_the_terminal() {
        assert!(decided_in_terminal("AskUserQuestion"));
        assert!(!decided_in_terminal("Bash"));
    }
}

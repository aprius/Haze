//! The detached remote bridge (`haze --remote-bridge`).
//!
//! - `PermissionRequest` hooks connect over the local socket and wait while
//!   the request is on the phone ([`Item`] of kind `Approval`).
//! - It follows the PTY host's agent states and tells when an agent waits for
//!   you in a way a decision cannot answer (a question, a plan, an agent with
//!   no permission hook) or finishes; you answer those with keys and replies
//!   typed into its terminal.
//! - Channels (Telegram) show items and turn what you press into [`Action`]s.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use base64::Engine;
use interprocess::local_socket::{prelude::*, Stream};
use parking_lot::Mutex;
use serde::Serialize;

use super::telegram::{self, Api, Row};
use super::text::{agent_name, cut, describe_input, describe_question, escape, place, render_screen, screen_tail};
use super::{idle, BridgeReply, BridgeRequest, BridgeStatus, Config, Decision, Presence, When};
use crate::pty::client::PtyClient;
use crate::pty::now_ms;
use crate::pty::protocol::{AgentStatus, Event, Reply, Request, SessionInfo};

/// Recent items kept to map buttons and replies back to their terminal.
const RECENT_ITEMS: usize = 100;
/// A waiting state is told about only if no permission request came with it by then.
const WAITING_SETTLE: Duration = Duration::from_millis(1500);
/// Input within this long counts as being back at the computer.
const BACK_WITHIN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// A permission request; a hook waits for the answer.
    Approval,
    /// The agent waits for you in its terminal.
    Waiting,
    /// The agent's turn ended (`error`: it failed).
    Done,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub kind: Kind,
    pub agent: String,
    pub terminal: Option<String>,
    pub place: String,
    pub tool: Option<String>,
    /// The command, file or input; only with details on.
    pub detail: Option<String>,
    pub message: Option<String>,
    /// The end of the terminal; only with details on.
    pub screen: Option<String>,
    /// Labels of the numbered choices on screen (a question's options): key
    /// `n` picks choice `n`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    pub error: bool,
    pub at: u64,
    /// Set once settled ("✅ Allowed", …).
    pub outcome: Option<String>,
}

impl Item {
    fn agent_label(&self) -> &str {
        agent_name(&self.agent)
    }
}

/// Why you are asked on the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    Always,
    Said,
    Idle,
}

#[derive(Debug, Clone, PartialEq)]
enum Settled {
    Allow,
    Deny(Option<String>),
    /// You came back to the computer.
    HandBack,
    /// Nobody answered in time.
    Expired,
    /// The hook went away (the agent was interrupted, or its timeout hit).
    Gone,
    /// It could not be sent anywhere.
    Undelivered,
}

impl Settled {
    fn decision(&self) -> Option<Decision> {
        match self {
            Settled::Allow => Some(Decision { allow: true, message: None }),
            Settled::Deny(m) => Some(Decision { allow: false, message: m.clone() }),
            _ => None,
        }
    }

    fn label(&self, wait: Duration) -> String {
        match self {
            Settled::Allow => "✅ Allowed".into(),
            Settled::Deny(None) => "❌ Denied".into(),
            Settled::Deny(Some(m)) => format!("❌ Denied: {}", cut(m, 200)),
            Settled::HandBack => "↩️ You are back: answer in the terminal".into(),
            Settled::Expired => format!("⌛ No answer in {} min: asking in the terminal", wait.as_secs() / 60),
            Settled::Gone => "⏹ Closed in the terminal".into(),
            Settled::Undelivered => "⚠️ Could not reach the phone: asked in the terminal".into(),
        }
    }
}

/// What you did on the phone.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Allow(String),
    Deny(String, Option<String>),
    /// Keys for the terminal of an item.
    Keys(String, String),
    /// A line typed into the terminal of an item, then Enter.
    Text(String, String),
    /// Keys, or a line, for a terminal with an agent (the web app's list).
    KeysTo(String, String),
    TextTo(String, String),
    Away(bool),
}

pub trait Channel: Send + Sync {
    /// Whether it went (or is on its way) to a phone.
    fn post(&self, item: &Item) -> bool;
    /// The item was settled (`item.outcome`).
    fn settle(&self, item: &Item);
    /// What it shows changed (the terminal's screen after a key).
    fn update(&self, _item: &Item) {}
}

struct Approval {
    item: Item,
    tx: mpsc::Sender<Settled>,
    origin: Origin,
}

/// A terminal's output, and its size as (cols, rows).
type Snapshot = (String, Option<(u16, u16)>);

/// Whether the Haze window is in front, as Haze last said.
struct Front {
    active: bool,
    since: Instant,
}

pub struct Bridge {
    /// When its executable was built, as it started.
    exe_stamp: Option<u64>,
    config: Mutex<Config>,
    front: Mutex<Front>,
    approvals: Mutex<HashMap<String, Approval>>,
    /// Terminal → the question or plan its agent just showed (tool, input).
    notes: Mutex<HashMap<String, (String, serde_json::Value, Instant)>>,
    recent: Mutex<VecDeque<Item>>,
    sessions: Mutex<HashMap<String, SessionInfo>>,
    pty: Mutex<Option<Arc<PtyClient>>>,
    /// Terminal → who waits for its snapshot.
    snapshots: Mutex<HashMap<String, mpsc::Sender<Snapshot>>>,
    looking: Mutex<()>,
    channels: Mutex<Vec<Arc<dyn Channel>>>,
    /// Shared with the channels, which report failed sends here.
    last_error: Arc<Mutex<Option<String>>>,
    next_id: AtomicU64,
}

/// Entry point for `haze --remote-bridge`.
pub fn run() -> Result<()> {
    let config = super::load()?;
    if !config.wants_bridge() {
        return Ok(());
    }
    let Some(listener) = super::listen()? else {
        return Ok(());
    };
    let bridge = Arc::new(Bridge {
        exe_stamp: super::exe_stamp(),
        config: Mutex::new(config.clone()),
        // Until Haze says otherwise: not in front (it may not be running).
        front: Mutex::new(Front { active: false, since: Instant::now() }),
        approvals: Default::default(),
        notes: Default::default(),
        recent: Default::default(),
        sessions: Default::default(),
        pty: Default::default(),
        snapshots: Default::default(),
        looking: Mutex::new(()),
        channels: Default::default(),
        last_error: Default::default(),
        next_id: AtomicU64::new(now_ms()),
    });
    if !config.telegram.token.is_empty() {
        let tg = Arc::new(TelegramChannel::new(&config, bridge.last_error.clone()));
        bridge.channels.lock().push(tg.clone());
        let bridge = bridge.clone();
        thread::spawn(move || tg.poll(bridge));
    }
    if config.web.enabled {
        match super::web::start(bridge.clone(), config.web.port) {
            Ok(web) => bridge.channels.lock().push(web),
            Err(e) => bridge.error(e),
        }
    }
    {
        let bridge = bridge.clone();
        thread::spawn(move || bridge.watch());
    }
    {
        let bridge = bridge.clone();
        thread::spawn(move || bridge.follow_pty());
    }
    for conn in listener.incoming() {
        let Ok(conn) = conn else { continue };
        let bridge = bridge.clone();
        thread::spawn(move || bridge.serve(conn));
    }
    Ok(())
}

fn exit() -> ! {
    super::remove_socket();
    std::process::exit(0)
}

impl Bridge {
    fn new_id(&self) -> String {
        format!("{:x}", self.next_id.fetch_add(1, Ordering::Relaxed) & 0xff_ffff_ffff)
    }

    pub(super) fn error(&self, e: impl std::fmt::Display) {
        *self.last_error.lock() = Some(e.to_string());
    }

    pub(super) fn config(&self) -> Config {
        self.config.lock().clone()
    }

    /// Settings just written by a channel, before the next reread.
    pub(super) fn reload_config(&self, config: Config) {
        *self.config.lock() = config;
    }

    pub(super) fn recent_items(&self) -> Vec<Item> {
        self.recent.lock().iter().cloned().collect()
    }

    pub(super) fn is_pending(&self, id: &str) -> bool {
        self.approvals.lock().contains_key(id)
    }

    /// The state of the agent in a terminal, if it has one.
    pub(super) fn agent_state(&self, terminal: &str) -> Option<String> {
        self.sessions.lock().get(terminal)?.agent.as_ref().map(|a| a.state.clone())
    }

    /// Terminals with an agent, latest change first: (terminal, status, place).
    pub(super) fn agent_list(&self) -> Vec<(String, AgentStatus, String)> {
        let mut list: Vec<(String, AgentStatus, String)> = self
            .sessions
            .lock()
            .values()
            .filter_map(|s| Some((s.id.clone(), s.agent.clone()?, place(Some(&s.cwd), Some(&s.title)))))
            .collect();
        list.sort_by_key(|(_, a, _)| std::cmp::Reverse(a.at));
        list
    }

    /// Whether, and why, requests go to the phone now.
    fn origin(&self) -> Option<Origin> {
        let config = self.config();
        if !config.ready() {
            return None;
        }
        if config.when == When::Always {
            return Some(Origin::Always);
        }
        if config.away {
            // At the keyboard a minute after saying away: back.
            let said_a_while_ago = now_ms().saturating_sub(config.away_since) > 60_000;
            if said_a_while_ago && self.back(&config) {
                self.set_away(false);
            } else {
                return Some(Origin::Said);
            }
        }
        let limit = config.idle_limit();
        let idle = idle::idle().is_some_and(|i| i >= limit);
        let out_of_haze = config.presence == Presence::Haze && self.out_of_haze() >= limit;
        (idle || out_of_haze).then_some(Origin::Idle)
    }

    /// How long Haze has not been in front (zero while it is).
    fn out_of_haze(&self) -> Duration {
        let front = self.front.lock();
        if front.active {
            Duration::ZERO
        } else {
            front.since.elapsed()
        }
    }

    fn set_front(&self, active: bool) {
        let mut front = self.front.lock();
        if front.active != active {
            *front = Front { active, since: Instant::now() };
        }
    }

    /// You are using the computer now (and, if away means out of Haze, Haze).
    fn back(&self, config: &Config) -> bool {
        let input = idle::idle().is_some_and(|i| i < BACK_WITHIN);
        input && (config.presence == Presence::Computer || self.front.lock().active)
    }

    fn set_away(&self, on: bool) {
        match super::update(|c| {
            c.away = on;
            c.away_since = if on { now_ms() } else { 0 };
        }) {
            Ok(c) => *self.config.lock() = c,
            Err(e) => self.error(e),
        }
    }

    pub(super) fn status(&self) -> BridgeStatus {
        BridgeStatus {
            version: env!("CARGO_PKG_VERSION").into(),
            pid: std::process::id(),
            exe_stamp: self.exe_stamp,
            active: self.origin().is_some(),
            out_of_haze_secs: Some(self.out_of_haze().as_secs()),
            idle_secs: idle::idle().map(|d| d.as_secs()),
            pending: self.approvals.lock().len(),
            last_error: self.last_error.lock().clone(),
        }
    }

    /// Whether any channel took it.
    fn post(&self, item: &Item) -> bool {
        {
            let mut recent = self.recent.lock();
            recent.push_back(item.clone());
            while recent.len() > RECENT_ITEMS {
                recent.pop_front();
            }
        }
        let channels = self.channels.lock().clone();
        let mut sent = false;
        for c in channels {
            sent |= c.post(item);
        }
        sent
    }

    fn recent_item(&self, id: &str) -> Option<Item> {
        self.recent.lock().iter().rev().find(|i| i.id == id).cloned()
    }

    fn place_of(&self, terminal: Option<&str>, cwd: Option<&str>) -> String {
        let session = terminal.and_then(|t| self.sessions.lock().get(t).cloned());
        match session {
            Some(s) => place(Some(cwd.unwrap_or(&s.cwd)), Some(&s.title)),
            None => place(cwd, None),
        }
    }

    // ------------------------------------------------------------ local socket

    fn serve(self: Arc<Self>, conn: Stream) {
        let conn = Arc::new(conn);
        let mut reader = BufReader::new(&*conn);
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let reply = match serde_json::from_str::<BridgeRequest>(line.trim()) {
            Ok(BridgeRequest::Presence { active }) => {
                self.set_front(active);
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    if let Ok(BridgeRequest::Presence { active }) = serde_json::from_str(line.trim()) {
                        self.set_front(active);
                    }
                }
                // Haze quit (or crashed).
                self.set_front(false);
                return;
            }
            Ok(BridgeRequest::Note { terminal, tool, input, .. }) => {
                self.notes.lock().insert(terminal, (tool, input, Instant::now()));
                BridgeReply::Ok
            }
            Ok(BridgeRequest::Status) => BridgeReply::Status { status: self.status() },
            Ok(BridgeRequest::Quit) => {
                let _ = answer(&conn, &BridgeReply::Ok);
                exit();
            }
            Ok(BridgeRequest::Ask { agent, terminal, tool, input, cwd }) => BridgeReply::Decision {
                decision: self.ask(&conn, agent, terminal, tool, input, cwd),
            },
            Err(_) => return,
        };
        let _ = answer(&conn, &reply);
    }

    fn ask(
        &self,
        conn: &Arc<Stream>,
        agent: String,
        terminal: Option<String>,
        tool: String,
        input: serde_json::Value,
        cwd: Option<String>,
    ) -> Option<Decision> {
        let origin = self.origin()?;
        let config = self.config();
        let item = Item {
            id: self.new_id(),
            kind: Kind::Approval,
            place: self.place_of(terminal.as_deref(), cwd.as_deref()),
            detail: config
                .details
                .then(|| describe_input(&tool, &input))
                .filter(|d| !d.is_empty()),
            tool: Some(tool),
            agent,
            terminal,
            message: None,
            screen: None,
            choices: Vec::new(),
            error: false,
            at: now_ms(),
            outcome: None,
        };
        let (tx, rx) = mpsc::channel();
        self.approvals.lock().insert(
            item.id.clone(),
            Approval { item: item.clone(), tx: tx.clone(), origin },
        );
        if !self.post(&item) {
            // Nobody would see it: the terminal asks at once.
            self.settle(&item.id, Settled::Undelivered);
            return None;
        }
        // The hook going away ends the wait (its agent was interrupted, or
        // killed it at its timeout).
        {
            let conn = conn.clone();
            thread::spawn(move || {
                let mut buf = [0u8; 64];
                while matches!((&*conn).read(&mut buf), Ok(n) if n > 0) {}
                let _ = tx.send(Settled::Gone);
            });
        }
        let wait = config.wait();
        let got = match rx.recv_timeout(wait) {
            Ok(Settled::Gone) => self.settle_or_take(&item.id, Settled::Gone, &rx),
            Ok(s) => s,
            Err(_) => {
                let s = self.settle_or_take(&item.id, Settled::Expired, &rx);
                if s == Settled::Expired {
                    // Still answerable from the phone, with keys.
                    self.tell_waiting(item.terminal.as_deref(), item.agent.clone(), Some("Waiting for permission".into()));
                }
                s
            }
        };
        got.decision()
    }

    /// Settles with `s`, or, when something else settled first, returns that.
    fn settle_or_take(&self, id: &str, s: Settled, rx: &mpsc::Receiver<Settled>) -> Settled {
        if self.settle(id, s.clone()) {
            return s;
        }
        // The winner was sent before it was removed.
        loop {
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(Settled::Gone) => continue,
                Ok(other) => return other,
                Err(_) => return s,
            }
        }
    }

    /// Ends a pending approval; false when it already was.
    fn settle(&self, id: &str, s: Settled) -> bool {
        let Some(approval) = self.approvals.lock().remove(id) else {
            return false;
        };
        let _ = approval.tx.send(s.clone());
        let mut item = approval.item;
        item.outcome = Some(s.label(self.config().wait()));
        if let Some(kept) = self.recent.lock().iter_mut().find(|i| i.id == id) {
            kept.outcome = item.outcome.clone();
        }
        let channels = self.channels.lock().clone();
        for c in channels {
            c.settle(&item);
        }
        true
    }

    // ------------------------------------------------------------ actions

    pub fn act(&self, action: Action) -> Result<String, String> {
        match action {
            Action::Allow(id) => {
                if self.settle(&id, Settled::Allow) {
                    Ok("Allowed".into())
                } else {
                    Err("Already answered".into())
                }
            }
            Action::Deny(id, message) => {
                if self.settle(&id, Settled::Deny(message)) {
                    Ok("Denied".into())
                } else {
                    Err("Already answered".into())
                }
            }
            Action::Keys(id, keys) => {
                let terminal = self.terminal_of(&id)?;
                self.write(&terminal, &keys)?;
                self.after_keys(&terminal);
                Ok("Sent".into())
            }
            Action::Text(id, text) => {
                let terminal = self.terminal_of(&id)?;
                self.write(&terminal, &text)?;
                // Separately, so a TUI agent takes the text as typed and Enter as submit.
                thread::sleep(Duration::from_millis(150));
                self.write(&terminal, "\r")?;
                Ok(format!("Typed into {}", self.place_of(Some(&terminal), None)))
            }
            Action::KeysTo(terminal, keys) => {
                self.agent_terminal(&terminal)?;
                self.write(&terminal, &keys)?;
                self.after_keys(&terminal);
                Ok("Sent".into())
            }
            Action::TextTo(terminal, text) => {
                self.agent_terminal(&terminal)?;
                self.write(&terminal, &text)?;
                thread::sleep(Duration::from_millis(150));
                self.write(&terminal, "\r")?;
                Ok(format!("Typed into {}", self.place_of(Some(&terminal), None)))
            }
            Action::Away(on) => {
                self.set_away(on);
                if !on {
                    self.hand_back(false);
                }
                Ok(if on { "Away".into() } else { "Back".into() })
            }
        }
    }

    /// Only terminals running an agent take input from the web app's list.
    fn agent_terminal(&self, terminal: &str) -> Result<(), String> {
        if self.pty.lock().is_none() || self.agent_state(terminal).is_none() {
            return Err("No agent in that terminal".into());
        }
        Ok(())
    }

    fn terminal_of(&self, item: &str) -> Result<String, String> {
        let terminal = self
            .recent_item(item)
            .and_then(|i| i.terminal)
            .ok_or("That terminal is not known any more")?;
        if self.pty.lock().is_none() || !self.sessions.lock().contains_key(&terminal) {
            return Err("That terminal is closed".into());
        }
        Ok(terminal)
    }

    fn write(&self, terminal: &str, data: &str) -> Result<(), String> {
        let pty = self.pty.lock().clone().ok_or("Haze's terminals are not running")?;
        pty.request(Request::Write { id: terminal.into(), data: data.into() })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    // ------------------------------------------------------------ settings and presence

    /// Reloads the settings, quits when turned off, and hands requests asked
    /// because you were idle back to the terminal once you are back.
    fn watch(self: Arc<Self>) {
        let token = self.config().telegram.token;
        loop {
            thread::sleep(Duration::from_secs(3));
            match super::load() {
                Ok(c) => {
                    if !c.enabled || c.telegram.token != token {
                        exit();
                    }
                    *self.config.lock() = c;
                }
                Err(e) => self.error(e),
            }
            // Also ends a said "away" once you are back (see `origin`).
            let _ = self.origin();
            let config = self.config();
            if !self.back(&config) {
                continue;
            }
            self.hand_back(config.away);
        }
    }

    /// Requests asked because you were away go back to the terminal (those
    /// asked because you said so, once you no longer do).
    fn hand_back(&self, still_said: bool) {
        let ids: Vec<String> = self
            .approvals
            .lock()
            .iter()
            .filter(|(_, a)| a.origin == Origin::Idle || (a.origin == Origin::Said && !still_said))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.settle(&id, Settled::HandBack);
        }
    }

    // ------------------------------------------------------------ terminals

    /// Keeps a connection to the PTY host while one runs (it never starts one).
    fn follow_pty(self: Arc<Self>) {
        loop {
            if self.pty.lock().is_none() && pty_host_running() {
                let me = self.clone();
                let client = Arc::new(PtyClient::new(Arc::new(move |ev| me.on_pty_event(ev))));
                match client.request(Request::List) {
                    Ok(Reply::Sessions { sessions }) => {
                        *self.sessions.lock() = sessions.into_iter().map(|s| (s.id.clone(), s)).collect();
                        *self.pty.lock() = Some(client);
                    }
                    Ok(_) => {}
                    Err(e) => self.error(e),
                }
            }
            thread::sleep(Duration::from_secs(5));
        }
    }

    fn refresh_sessions(&self) {
        let Some(pty) = self.pty.lock().clone() else { return };
        if let Ok(Reply::Sessions { sessions }) = pty.request(Request::List) {
            *self.sessions.lock() = sessions.into_iter().map(|s| (s.id.clone(), s)).collect();
        }
    }

    fn on_pty_event(self: &Arc<Self>, ev: Option<Event>) {
        match ev {
            None => {
                *self.pty.lock() = None;
                self.sessions.lock().clear();
            }
            Some(Event::Snapshot { id, data, size }) => {
                if let Some(tx) = self.snapshots.lock().remove(&id) {
                    let _ = tx.send((data, size));
                }
            }
            Some(Event::Exit { id, .. }) => {
                self.sessions.lock().remove(&id);
            }
            Some(Event::Agent { id, status }) => {
                let known = self.sessions.lock().contains_key(&id);
                let prev = if known {
                    let mut sessions = self.sessions.lock();
                    let s = sessions.get_mut(&id).expect("known");
                    std::mem::replace(&mut s.agent, status.clone())
                } else {
                    None
                };
                if !known {
                    // Events come from the reader thread: list from another one.
                    let me = self.clone();
                    thread::spawn(move || me.refresh_sessions());
                }
                let me = self.clone();
                thread::spawn(move || me.on_agent(id, prev, status));
            }
            Some(Event::Output { .. }) => {}
        }
    }

    fn on_agent(&self, terminal: String, prev: Option<AgentStatus>, now: Option<AgentStatus>) {
        let Some(now) = now else { return };
        let was = prev.as_ref().map(|p| p.state.as_str());
        let checking = now.checks.iter().any(|c| c.state == "running");
        if was == Some("waiting") && now.state != "waiting" {
            self.close_notices(&terminal);
        }
        if now.state == "working" {
            // A question it showed is answered: a later wait is about something else.
            self.notes.lock().remove(&terminal);
        }
        match now.state.as_str() {
            "waiting" if was != Some("waiting") => {
                thread::sleep(WAITING_SETTLE);
                let still = self
                    .sessions
                    .lock()
                    .get(&terminal)
                    .and_then(|s| s.agent.as_ref())
                    .is_some_and(|a| a.state == "waiting");
                let asked = self
                    .approvals
                    .lock()
                    .values()
                    .any(|a| a.item.terminal.as_deref() == Some(&terminal));
                if still && !asked && self.origin().is_some() {
                    self.tell_waiting(Some(&terminal), now.agent, now.message);
                }
            }
            "done" | "error" if !checking => {
                let was_checking = prev.as_ref().is_some_and(|p| p.checks.iter().any(|c| c.state == "running"));
                let ended = was == Some("working") || (was == Some("done") && was_checking);
                if ended && self.config().notify_done && self.origin().is_some() {
                    self.tell_done(&terminal, &now);
                }
            }
            _ => {}
        }
    }

    /// Once the agent has redrawn for a key (an arrow moves its selection),
    /// what its notices show is the screen now, so the phone sees the effect.
    fn after_keys(&self, terminal: &str) {
        if !self.config().details {
            return;
        }
        // Only the notice still open for it (older ones are answered).
        let Some(mut item) = self.open_notice(terminal) else { return };
        // As soon as it has redrawn: look again in a moment, then less often
        // (each look copies the terminal's output), for a second at most.
        let started = Instant::now();
        let mut screen = None;
        for wait in [60, 80, 120, 160, 240, 320, 400] {
            thread::sleep(Duration::from_millis(wait));
            screen = self.screen(terminal, 30);
            if screen != item.screen || started.elapsed() > Duration::from_millis(1200) {
                break;
            }
        }
        if screen.is_none() || screen == item.screen {
            return;
        }
        item.screen = screen;
        if let Some(i) = self.recent.lock().iter_mut().find(|i| i.id == item.id) {
            i.screen = item.screen.clone();
        }
        let channels = self.channels.lock().clone();
        for c in &channels {
            c.update(&item);
        }
    }

    /// The latest "needs you" notice for a terminal, if not yet answered.
    fn open_notice(&self, terminal: &str) -> Option<Item> {
        let recent = self.recent.lock();
        let last = recent.iter().rev().find(|i| i.terminal.as_deref() == Some(terminal))?;
        (last.kind == Kind::Waiting && last.outcome.is_none()).then(|| last.clone())
    }

    /// The agent went on (answered here or at the computer): its notices
    /// lose their buttons, which would now type into a working agent.
    fn close_notices(&self, terminal: &str) {
        let closed: Vec<Item> = self
            .recent
            .lock()
            .iter_mut()
            .filter(|i| i.kind == Kind::Waiting && i.terminal.as_deref() == Some(terminal) && i.outcome.is_none())
            .map(|i| {
                i.outcome = Some("✔️ Answered".into());
                i.clone()
            })
            .collect();
        let channels = self.channels.lock().clone();
        for item in &closed {
            for c in &channels {
                c.update(item);
            }
        }
    }

    pub(super) fn screen(&self, terminal: &str, lines: usize) -> Option<String> {
        let pty = self.pty.lock().clone()?;
        // One at a time: a second look at the same terminal would take the
        // first one's snapshot (and the phone and Telegram may look together).
        let _one = self.looking.lock();
        let (tx, rx) = mpsc::channel();
        self.snapshots.lock().insert(terminal.into(), tx);
        pty.notify(Request::Attach { id: terminal.into() }).ok()?;
        let got = rx.recv_timeout(Duration::from_secs(5)).ok();
        let _ = pty.notify(Request::Detach { id: terminal.into() });
        self.snapshots.lock().remove(terminal);
        let (data, size) = got?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
        let (cols, rows) = size.unwrap_or((120, 40));
        let text = render_screen(&bytes, cols, rows);
        Some(screen_tail(&text, lines)).filter(|s| !s.trim().is_empty())
    }

    fn tell_waiting(&self, terminal: Option<&str>, agent: String, message: Option<String>) {
        let Some(terminal) = terminal else { return };
        let details = self.config().details;
        // The question or plan the agent shows, if its hook said so just now.
        let note = self
            .notes
            .lock()
            .remove(terminal)
            .filter(|(_, _, at)| at.elapsed() < Duration::from_secs(120));
        let (question, choices) = match (&note, details) {
            (Some((tool, input, _)), true) => describe_question(tool, input),
            _ => (None, Vec::new()),
        };
        let item = Item {
            id: self.new_id(),
            kind: Kind::Waiting,
            agent,
            terminal: Some(terminal.into()),
            place: self.place_of(Some(terminal), None),
            tool: note.map(|(tool, _, _)| tool),
            detail: None,
            message: question.or(message),
            screen: if details { self.screen(terminal, 30) } else { None },
            choices,
            error: false,
            at: now_ms(),
            outcome: None,
        };
        self.post(&item);
    }

    fn tell_done(&self, terminal: &str, status: &AgentStatus) {
        let details = self.config().details;
        let failed = status.state == "error" || status.checks.iter().any(|c| c.state == "fail");
        let checks: Vec<String> = status
            .checks
            .iter()
            .map(|c| {
                let mark = if c.state == "ok" { "✓" } else { "✗" };
                match &c.summary {
                    Some(s) => format!("{mark} {}: {s}", c.name),
                    None => format!("{mark} {}", c.name),
                }
            })
            .collect();
        let message = [status.message.clone(), (!checks.is_empty()).then(|| checks.join("\n"))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n");
        let item = Item {
            id: self.new_id(),
            kind: Kind::Done,
            agent: status.agent.clone(),
            terminal: Some(terminal.into()),
            place: self.place_of(Some(terminal), None),
            tool: None,
            detail: None,
            message: Some(message).filter(|m| !m.is_empty()),
            screen: if details { self.screen(terminal, 15) } else { None },
            choices: Vec::new(),
            error: failed,
            at: now_ms(),
            outcome: None,
        };
        self.post(&item);
    }

    /// Terminals with an agent, for `/list`.
    fn agents(&self) -> Vec<String> {
        self.agent_list()
            .into_iter()
            .map(|(_, a, place)| {
                let state = match a.state.as_str() {
                    "working" => "🔵 working",
                    "waiting" => "🟡 waiting for you",
                    "done" => "🟢 done",
                    "error" => "🔴 error",
                    other => other,
                };
                format!("{} · {state} — {place}", agent_name(&a.agent))
            })
            .collect()
    }
}

fn answer(conn: &Stream, reply: &BridgeReply) -> std::io::Result<()> {
    let mut line = serde_json::to_string(reply).map_err(std::io::Error::other)?;
    line.push('\n');
    let mut w = conn;
    w.write_all(line.as_bytes())?;
    w.flush()
}

fn pty_host_running() -> bool {
    crate::pty::socket_name().is_ok_and(|n| Stream::connect(n).is_ok())
}

// ---------------------------------------------------------------- Telegram

/// What a reply to one of the bot's messages is for.
#[derive(Debug, Clone)]
enum ReplyTo {
    /// Typed into the terminal of this item.
    Item(String),
    /// The reason for denying this approval.
    Reason(String),
}

struct TelegramChannel {
    api: Api,
    chat: Mutex<Option<i64>>,
    /// The bridge's last error, for a failed send.
    error: Arc<Mutex<Option<String>>>,
    /// Approval id → its message, to show the outcome on it.
    messages: Mutex<HashMap<String, i64>>,
    replies: Mutex<VecDeque<(i64, ReplyTo)>>,
}

/// Keys a phone can press in a terminal: (name, label, bytes).
pub const KEYS: &[(&str, &str, &str)] = &[
    ("1", "1", "1"),
    ("2", "2", "2"),
    ("3", "3", "3"),
    ("enter", "⏎ Enter", "\r"),
    ("esc", "Esc", "\u{1b}"),
    ("up", "↑", "\u{1b}[A"),
    ("down", "↓", "\u{1b}[B"),
];

pub fn key_bytes(name: &str) -> Option<&'static str> {
    // Any choice number, beyond the 1-3 shown by default.
    const DIGITS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
    if let Some(d) = DIGITS.iter().find(|d| **d == name) {
        return Some(d);
    }
    KEYS.iter().find(|(n, _, _)| *n == name).map(|(_, _, b)| *b)
}

pub fn render(item: &Item) -> (String, Vec<Row>) {
    let agent = escape(item.agent_label());
    let mut text = match item.kind {
        Kind::Approval => format!(
            "🔐 <b>{agent}</b> asks to use <b>{}</b>",
            escape(item.tool.as_deref().unwrap_or("a tool"))
        ),
        Kind::Waiting => format!("🟡 <b>{agent}</b> needs you"),
        Kind::Done if item.error => format!("🔴 <b>{agent}</b> stopped"),
        Kind::Done => format!("✅ <b>{agent}</b> finished"),
    };
    if !item.place.is_empty() {
        text.push_str(&format!("\n📁 {}", escape(&item.place)));
    }
    // Telegram takes 4096 characters (counted without the markup): the
    // question or plan, then the command, then what room is left for the screen.
    let mut room: usize = 3700;
    if let Some(m) = &item.message {
        let m = cut(m, 1500);
        room = room.saturating_sub(m.chars().count());
        text.push_str(&format!("\n<i>{}</i>", escape(&m)));
    }
    if let Some(d) = &item.detail {
        let d = cut(d, 1500);
        room = room.saturating_sub(d.chars().count());
        text.push_str(&format!("\n<pre>{}</pre>", escape(&d)));
    }
    if let Some(s) = item.screen.as_ref().filter(|_| room > 200) {
        text.push_str(&format!("\n<pre>{}</pre>", escape(&super::text::tail(s, room.min(1800)))));
    }
    if let Some(outcome) = &item.outcome {
        text.push_str(&format!("\n\n<b>{}</b>", escape(outcome)));
        return (text, Vec::new());
    }
    let id = &item.id;
    let rows = match item.kind {
        Kind::Approval => vec![
            vec![("✅ Allow".to_string(), format!("a:{id}")), ("❌ Deny".to_string(), format!("d:{id}"))],
            vec![("💬 Deny with a reason".to_string(), format!("r:{id}"))],
        ],
        Kind::Waiting => {
            text.push_str("\n↩️ <i>Reply to this message to type into the terminal.</i>");
            let key = |(n, l, _): &(&str, &str, &str)| (l.to_string(), format!("k:{id}:{n}"));
            if item.choices.is_empty() {
                vec![KEYS[..5].iter().map(key).collect(), KEYS[5..].iter().map(key).collect()]
            } else {
                // One button per choice, named, then the keys to move and confirm.
                let mut rows: Vec<Row> = item
                    .choices
                    .iter()
                    .take(9)
                    .enumerate()
                    .map(|(i, label)| vec![(format!("{} · {}", i + 1, cut(label, 40)), format!("k:{id}:{}", i + 1))])
                    .collect();
                rows.push(KEYS[3..].iter().map(key).collect());
                rows
            }
        }
        Kind::Done => {
            if item.terminal.is_some() {
                text.push_str("\n↩️ <i>Reply to this message to give it the next prompt.</i>");
            }
            Vec::new()
        }
    };
    (text, rows)
}

const HELP: &str = "Haze sends you what agents need while you are away from the computer.\n\
• Allow or deny their requests with the buttons.\n\
• Reply to a message to type into that agent's terminal.\n\n\
/away – send everything here now\n/back – I'm at the computer\n/status – what Haze sees\n/list – agents in Haze terminals";

impl TelegramChannel {
    fn new(config: &Config, error: Arc<Mutex<Option<String>>>) -> Self {
        Self {
            api: Api::new(&config.telegram.token),
            chat: Mutex::new(config.telegram.chat_id),
            error,
            messages: Default::default(),
            replies: Default::default(),
        }
    }

    fn remember_reply(&self, message: i64, to: ReplyTo) {
        let mut replies = self.replies.lock();
        replies.push_back((message, to));
        while replies.len() > RECENT_ITEMS * 2 {
            replies.pop_front();
        }
    }

    fn reply_target(&self, message: i64) -> Option<ReplyTo> {
        self.replies.lock().iter().rev().find(|(m, _)| *m == message).map(|(_, t)| t.clone())
    }

    fn poll(self: Arc<Self>, bridge: Arc<Bridge>) {
        // Start after what is already there: an old button press must not
        // answer something new.
        let mut offset = loop {
            match self.api.get_updates(-1, 0) {
                Ok(updates) => break updates.last().map_or(0, |u| u.update_id + 1),
                Err(e) => {
                    bridge.error(e);
                    thread::sleep(Duration::from_secs(10));
                }
            }
        };
        let mut failures = 0u32;
        loop {
            match self.api.get_updates(offset, telegram::POLL_SECS) {
                Ok(updates) => {
                    // Reachable again: the polling error is over.
                    if failures > 0 {
                        *bridge.last_error.lock() = None;
                    }
                    failures = 0;
                    for u in updates {
                        offset = offset.max(u.update_id + 1);
                        self.handle(&bridge, u);
                    }
                }
                Err(e) => {
                    bridge.error(e);
                    failures += 1;
                    thread::sleep(Duration::from_secs(u64::from(failures.min(12)) * 5));
                }
            }
        }
    }

    fn handle(&self, bridge: &Bridge, u: telegram::Update) {
        let chat = *self.chat.lock();
        if let Some(q) = u.callback_query {
            let from_chat = q.message.as_ref().map(|m| m.chat.id);
            // A private chat's id is its user's: only you press the buttons.
            if chat.is_none() || from_chat != chat || Some(q.from.id) != chat {
                self.api.answer_callback(&q.id, "Not paired with this Haze");
                return;
            }
            let data = q.data.unwrap_or_default();
            let result = match data.split(':').collect::<Vec<_>>()[..] {
                ["a", id] => bridge.act(Action::Allow(id.into())),
                ["d", id] => bridge.act(Action::Deny(id.into(), None)),
                ["r", id] => {
                    if bridge.approvals.lock().contains_key(id) {
                        match self.api.ask_reply(chat.unwrap(), "💬 Why deny it? Reply with the reason; the agent reads it.", "Reason") {
                            Ok(m) => {
                                self.remember_reply(m, ReplyTo::Reason(id.into()));
                                Ok("Write the reason".into())
                            }
                            Err(e) => Err(e.to_string()),
                        }
                    } else {
                        Err("Already answered".into())
                    }
                }
                ["k", id, key] => match key_bytes(key) {
                    Some(bytes) => bridge.act(Action::Keys(id.into(), bytes.into())),
                    None => Err("Unknown key".into()),
                },
                _ => Err("Unknown button".into()),
            };
            match result {
                Ok(t) | Err(t) => self.api.answer_callback(&q.id, &t),
            }
            return;
        }
        let Some(msg) = u.message else { return };
        let text = msg.text.clone().unwrap_or_default();
        let text = text.trim();
        if chat.is_none() {
            self.pair(bridge, &msg, text);
            return;
        }
        if Some(msg.chat.id) != chat {
            return;
        }
        let chat = msg.chat.id;
        if let Some(target) = msg.reply_to_message.as_ref().and_then(|r| self.reply_target(r.message_id)) {
            let result = match target {
                ReplyTo::Item(id) => bridge.act(Action::Text(id, text.to_string())),
                ReplyTo::Reason(id) => bridge.act(Action::Deny(id, Some(text.to_string()))),
            };
            let line = match result {
                Ok(t) => format!("⌨️ {}", escape(&t)),
                Err(t) => format!("⚠️ {}", escape(&t)),
            };
            let _ = self.api.send(chat, &line, &[], Some(msg.message_id));
            return;
        }
        let command = text.split_whitespace().next().unwrap_or("").split('@').next().unwrap_or("");
        let reply = match command {
            "/away" => {
                bridge.set_away(true);
                "🌙 Away: requests come here until you send /back or use the computer again.".to_string()
            }
            "/back" => {
                bridge.set_away(false);
                "💻 Back: requests stay in the terminal while you use the computer.".to_string()
            }
            "/status" => status_text(bridge),
            "/list" => {
                let agents = bridge.agents();
                if agents.is_empty() {
                    "No agents in Haze terminals right now.".to_string()
                } else {
                    agents.iter().map(|l| escape(l)).collect::<Vec<_>>().join("\n")
                }
            }
            _ => escape(HELP),
        };
        let _ = self.api.send(chat, &reply, &[], None);
    }

    fn pair(&self, bridge: &Bridge, msg: &telegram::Message, text: &str) {
        let Some(code) = text.strip_prefix("/start") else { return };
        let code = code.trim();
        if msg.chat.kind.as_deref() != Some("private") {
            return;
        }
        let wanted = bridge.config().telegram.pair_code;
        if code.is_empty() || wanted.as_deref() != Some(code) {
            let _ = self.api.send_text(msg.chat.id, "This is not the code Haze shows. Open the link from Haze's settings (Remote) to pair.");
            return;
        }
        let user = msg.from.as_ref().map(|u| u.label());
        match super::update(|c| {
            c.telegram.chat_id = Some(msg.chat.id);
            c.telegram.user = user.clone();
            c.telegram.pair_code = None;
        }) {
            Ok(c) => {
                *bridge.config.lock() = c;
                *self.chat.lock() = Some(msg.chat.id);
                let _ = self.api.send(msg.chat.id, &format!("✅ Paired with Haze.\n\n{}", escape(HELP)), &[], None);
            }
            Err(e) => bridge.error(e),
        }
    }
}

fn status_text(bridge: &Bridge) -> String {
    let config = bridge.config();
    let s = bridge.status();
    let when = match (config.when, config.away) {
        (When::Always, _) => "every request comes here".to_string(),
        (_, true) => "you said you are away".to_string(),
        _ => {
            let idle = match s.idle_secs {
                Some(secs) => format!("idle {} min", secs / 60),
                None => "idle time unknown here (send /away)".to_string(),
            };
            match (config.presence, s.out_of_haze_secs) {
                (Presence::Haze, Some(0)) => format!("Haze in front, {idle} (away after {} min)", config.idle_minutes),
                (Presence::Haze, Some(secs)) => {
                    format!("out of Haze {} min, {idle} (away after {} min)", secs / 60, config.idle_minutes)
                }
                _ => format!("{idle} (away after {} min)", config.idle_minutes),
            }
        }
    };
    format!(
        "{} {}\nWaiting on you: {}\nHaze {}",
        if s.active { "🌙 Sending here:" } else { "💻 At the computer:" },
        escape(&when),
        s.pending,
        s.version
    )
}

impl Channel for TelegramChannel {
    fn post(&self, item: &Item) -> bool {
        let Some(chat) = *self.chat.lock() else { return false };
        let (text, rows) = render(item);
        // Once more after a moment: a network hiccup should not lose it.
        let sent = self.api.send(chat, &text, &rows, None).or_else(|_| {
            thread::sleep(Duration::from_secs(2));
            self.api.send(chat, &text, &rows, None)
        });
        match sent {
            Ok(m) => {
                if item.terminal.is_some() && item.kind != Kind::Approval {
                    self.remember_reply(m, ReplyTo::Item(item.id.clone()));
                }
                if matches!(item.kind, Kind::Approval | Kind::Waiting) {
                    let mut messages = self.messages.lock();
                    // Old notices stop following the screen; they are not answered.
                    if messages.len() > 200 {
                        messages.clear();
                    }
                    messages.insert(item.id.clone(), m);
                }
                true
            }
            Err(e) => {
                *self.error.lock() = Some(format!("Telegram: {e}"));
                false
            }
        }
    }

    fn settle(&self, item: &Item) {
        let Some(chat) = *self.chat.lock() else { return };
        let Some(message) = self.messages.lock().remove(&item.id) else { return };
        let (text, rows) = render(item);
        let _ = self.api.edit(chat, message, &text, &rows);
    }

    fn update(&self, item: &Item) {
        let Some(chat) = *self.chat.lock() else { return };
        let message = if item.outcome.is_some() {
            self.messages.lock().remove(&item.id)
        } else {
            self.messages.lock().get(&item.id).copied()
        };
        let Some(message) = message else { return };
        let (text, rows) = render(item);
        // Unchanged text is refused by Telegram: nothing to do then.
        let _ = self.api.edit(chat, message, &text, &rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: Kind) -> Item {
        Item {
            id: "abc".into(),
            kind,
            agent: "claude".into(),
            terminal: Some("t1".into()),
            place: "Haze · <tab>".into(),
            tool: Some("Bash".into()),
            detail: Some("rm -rf build && echo <done>".into()),
            message: None,
            screen: None,
            choices: Vec::new(),
            error: false,
            at: 0,
            outcome: None,
        }
    }

    #[test]
    fn renders_an_approval_and_its_outcome() {
        let (text, rows) = render(&item(Kind::Approval));
        assert!(text.contains("<b>Claude Code</b> asks to use <b>Bash</b>"));
        assert!(text.contains("Haze · &lt;tab&gt;"));
        assert!(text.contains("<pre>rm -rf build &amp;&amp; echo &lt;done&gt;</pre>"));
        assert_eq!(rows[0][0].1, "a:abc");
        assert_eq!(rows[0][1].1, "d:abc");
        assert_eq!(rows[1][0].1, "r:abc");
        let mut done = item(Kind::Approval);
        done.outcome = Some(Settled::Allow.label(Duration::from_secs(60)));
        let (text, rows) = render(&done);
        assert!(text.ends_with("<b>✅ Allowed</b>"));
        assert!(rows.is_empty());
    }

    #[test]
    fn waiting_items_offer_keys() {
        let (text, rows) = render(&item(Kind::Waiting));
        assert!(text.contains("needs you"));
        assert!(text.contains("Reply to this message"));
        let all: Vec<&str> = rows.iter().flatten().map(|(_, d)| d.as_str()).collect();
        assert!(all.contains(&"k:abc:1") && all.contains(&"k:abc:enter") && all.contains(&"k:abc:esc"));
        assert_eq!(key_bytes("esc"), Some("\u{1b}"));
        assert_eq!(key_bytes("rm"), None);
    }

    #[test]
    fn choices_become_named_buttons() {
        let mut it = item(Kind::Waiting);
        it.choices = vec!["React".into(), "Vue".into()];
        it.message = Some("Which framework?".into());
        let (text, rows) = render(&it);
        assert!(text.contains("<i>Which framework?</i>"));
        assert_eq!(rows[0], vec![("1 · React".to_string(), "k:abc:1".to_string())]);
        assert_eq!(rows[1], vec![("2 · Vue".to_string(), "k:abc:2".to_string())]);
        assert!(rows[2].iter().any(|(_, d)| d == "k:abc:enter"));
        assert_eq!(key_bytes("7"), Some("7"));
    }

    #[test]
    fn long_items_fit_a_telegram_message() {
        let mut it = item(Kind::Waiting);
        it.message = Some("q".repeat(5000));
        it.screen = Some("s\n".repeat(5000));
        let (text, _) = render(&it);
        let visible = text.replace("<i>", "").replace("</i>", "").replace("<pre>", "").replace("</pre>", "").replace("<b>", "").replace("</b>", "");
        assert!(visible.chars().count() < 4096, "{}", visible.chars().count());
    }

    #[test]
    fn settled_decisions() {
        assert_eq!(Settled::Allow.decision(), Some(Decision { allow: true, message: None }));
        assert_eq!(
            Settled::Deny(Some("no".into())).decision(),
            Some(Decision { allow: false, message: Some("no".into()) })
        );
        assert_eq!(Settled::Expired.decision(), None);
        assert_eq!(Settled::HandBack.decision(), None);
        assert_eq!(Settled::Gone.decision(), None);
    }
}

//! AI agent hooks. Claude Code, Codex, Gemini CLI, Antigravity, OpenCode and
//! Command Code call
//! `haze --agent-hook <agent> …` (installed into their user config on
//! request); the hook reports the agent's state for the terminal it runs in
//! (`HAZE_TERMINAL_ID`) to the PTY host, which keeps it with the session and
//! tells every Haze window. Deep Code has no hook command: its `notify` runs
//! Haze with no arguments, and `HAZE_AGENT_HOOK=deepcode` in the settings'
//! `env` says what to report.
//!
//! State is only ever taken from these lifecycle events (or from the status
//! sequences an agent prints, see `pty::osc`), and nothing from the prompt or
//! transcript is stored.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use interprocess::local_socket::{prelude::*, Stream};
use serde::{Deserialize, Serialize};

use crate::pty::protocol::{write_frame, AgentStatus, ClientMsg, Request};
use crate::pty::{now_ms, socket_name};

pub const HOOK_FLAG: &str = "--agent-hook";

/// Deep Code runs `notify` with no arguments. This variable in its settings'
/// `env` tells the Haze executable it points at what to report.
pub const DEEPCODE_ENV: &str = "HAZE_AGENT_HOOK";

/// Claude Code events Haze listens to.
const CLAUDE_EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Notification",
    "Stop",
    "StopFailure",
    "SessionEnd",
];

/// Codex lifecycle hooks (`hooks.json`), named like Claude Code's.
const CODEX_EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Stop",
    "Interrupt",
    "SessionEnd",
];

/// Gemini CLI hooks (`settings.json`). Model events fire too often to be worth it.
const GEMINI_EVENTS: &[&str] = &[
    "SessionStart",
    "BeforeAgent",
    "BeforeTool",
    "AfterTool",
    "Notification",
    "AfterAgent",
    "SessionEnd",
];

/// Antigravity CLI hooks (`~/.gemini/config/hooks.json`). Its tool hook has no
/// permission event, so tabs show working / done but never waiting.
const ANTIGRAVITY_EVENTS: &[&str] = &["SessionStart", "PreInvocation", "PostToolUse", "Stop"];

/// Command Code hooks (`~/.commandcode/settings.json`), laid out and named like
/// Claude Code's. It has no prompt or permission event: tabs turn working at
/// the first tool call and never show waiting.
const COMMANDCODE_EVENTS: &[&str] = &["SessionStart", "PreToolUse", "PostToolUse", "Stop"];

/// Name of Haze's entry in Antigravity's `hooks.json`.
const ANTIGRAVITY_ENTRY: &str = "haze";

/// Maps a Claude Code hook payload to a state (`None` = clear the agent).
pub fn claude_state(payload: &serde_json::Value) -> Option<Option<(&'static str, Option<String>)>> {
    let event = payload.get("hook_event_name")?.as_str()?;
    let message = payload
        .get("message")
        .and_then(|m| m.as_str())
        .map(str::to_string);
    Some(match event {
        "SessionStart" => Some(("idle", None)),
        // PostToolUse also ends "waiting" once a permission was granted and the tool ran.
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" => Some(("working", None)),
        "PermissionRequest" => Some(("waiting", Some("Waiting for permission".into()))),
        "Notification" => {
            let kind = payload
                .get("notification_type")
                .or_else(|| payload.get("type"))
                .and_then(|k| k.as_str())
                .unwrap_or("");
            let text = message.clone().unwrap_or_default().to_lowercase();
            match kind {
                "idle_prompt" | "agent_completed" => Some(("done", message)),
                "permission_prompt"
                | "elicitation_dialog"
                | "elicitation_url_dialog"
                | "agent_needs_input" => Some(("waiting", message)),
                // No type: older versions only send a message.
                "" if text.contains("waiting for your input") => Some(("done", message)),
                "" if text.contains("permission") || text.contains("approv") => {
                    Some(("waiting", message))
                }
                // Informational notifications (auth, quota…) do not change the state.
                _ => return None,
            }
        }
        // Codex: the user stopped the turn.
        "Stop" | "Interrupt" => Some(("done", None)),
        "StopFailure" => Some(("error", message)),
        "SessionEnd" => None,
        _ => return None,
    })
}

/// Maps a Gemini CLI hook event to a state (`None` = clear the agent).
pub fn gemini_state(
    event: &str,
    payload: &serde_json::Value,
) -> Option<Option<(&'static str, Option<String>)>> {
    let message = payload
        .get("message")
        .and_then(|m| m.as_str())
        .map(str::to_string);
    Some(match event {
        "SessionStart" => Some(("idle", None)),
        // AfterTool also ends "waiting" once a tool was allowed and ran.
        "BeforeAgent" | "BeforeTool" | "AfterTool" => Some(("working", None)),
        "Notification" => match payload.get("notification_type").and_then(|t| t.as_str()) {
            Some("ToolPermission") => {
                Some(("waiting", message.or(Some("Waiting for permission".into()))))
            }
            _ => return None,
        },
        "AfterAgent" => Some(("done", None)),
        "SessionEnd" => None,
        _ => return None,
    })
}

/// Maps an Antigravity hook event to a state.
pub fn antigravity_state(
    event: &str,
    payload: &serde_json::Value,
) -> Option<Option<(&'static str, Option<String>)>> {
    Some(match event {
        "SessionStart" => Some(("idle", None)),
        "PreInvocation" | "PostToolUse" => Some(("working", None)),
        // Stop also fires when the loop pauses with work left (`fullyIdle` false).
        "Stop" => match payload.get("terminationReason").and_then(|r| r.as_str()) {
            Some("error") => Some(("error", payload.get("error").and_then(|e| e.as_str()).map(str::to_string))),
            _ => Some(("done", None)),
        },
        _ => return None,
    })
}

/// States the OpenCode plugin reports as they are.
fn opencode_state(state: &str) -> Option<Option<&'static str>> {
    Some(match state {
        "idle" => Some("idle"),
        "working" => Some("working"),
        "waiting" => Some("waiting"),
        "done" => Some("done"),
        "error" => Some("error"),
        "clear" => None,
        _ => return None,
    })
}

/// Deep Code's `notify` reports the end of a turn in `STATUS`.
fn deepcode_state(status: &str) -> Option<&'static str> {
    match status {
        "completed" => Some("done"),
        "failed" => Some("error"),
        _ => None,
    }
}

/// Entry point for `haze --agent-hook <agent> [payload]`. Never fails loudly:
/// a hook must not disturb the agent.
pub fn run_hook(args: &[String]) {
    let _ = try_run_hook(args);
}

/// Entry point for Deep Code's `notify`, which runs Haze with no arguments.
/// Returns false when this is an ordinary launch, not a notification.
pub fn run_notify_hook() -> bool {
    if std::env::var(DEEPCODE_ENV).as_deref() != Ok("deepcode") {
        return false;
    }
    let Ok(state) = std::env::var("STATUS") else {
        return false;
    };
    let message = match state.as_str() {
        "failed" => std::env::var("FAIL_REASON").ok(),
        _ => std::env::var("TITLE").ok(),
    }
    .filter(|m| !m.trim().is_empty());
    let mut args = vec!["deepcode".to_string(), state];
    if let Some(message) = message {
        args.push(message);
    }
    run_hook(&args);
    true
}

fn try_run_hook(args: &[String]) -> Result<()> {
    let agent = args.first().map(String::as_str).unwrap_or("claude");
    let arg = args.get(1).map(String::as_str);
    // `StatusLine` only reports rate limits (and prints nothing to stdout).
    if arg == Some("StatusLine") {
        let mut input = String::new();
        let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
        if let Ok(payload) = serde_json::from_str::<serde_json::Value>(&input) {
            if let Some(limit) = parse_limits(agent, &payload, now_ms()) {
                let _ = save_agent_limit(limit);
            }
        }
        return Ok(());
    }
    // Antigravity parses a hook's stdout as JSON; `{}` means "no change".
    if agent == "antigravity" {
        println!("{{}}");
    }
    let Ok(id) = std::env::var("HAZE_TERMINAL_ID") else {
        // Outside Haze's terminals there is no badge, but a permission
        // request can still go to the phone.
        if matches!(agent, "claude" | "codex") && arg.is_none_or(|a| a == "PermissionRequest") {
            let mut input = String::new();
            let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
            let payload: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
            let event = arg.or_else(|| payload.get("hook_event_name").and_then(|e| e.as_str()));
            if event == Some("PermissionRequest") {
                ask_phone(agent, &payload, None);
            }
        }
        return Ok(());
    };
    // Where the agent works, when this hook is it getting a prompt.
    let mut permission_request: Option<serde_json::Value> = None;
    let mut prompt_in: Option<(PathBuf, Option<String>)> = None;
    let status = match (agent, arg) {
        // Codex `notify` passes its notification JSON as the last argument.
        ("codex", Some(a)) if a.starts_with('{') => {
            let payload: serde_json::Value = serde_json::from_str(a).unwrap_or_default();
            if let Some(limit) = parse_limits(agent, &payload, now_ms()) {
                let _ = save_agent_limit(limit);
            }
            let kind = payload.get("type").and_then(|t| t.as_str()).unwrap_or("");
            match kind {
                "agent-turn-complete" => Some(status("codex", "done", None)),
                "approval-requested" => Some(status("codex", "waiting", None)),
                _ => return Ok(()),
            }
        }
        ("opencode", Some(state)) => match opencode_state(state) {
            None => return Ok(()),
            Some(None) => None,
            Some(Some(state)) => Some(status("opencode", state, args.get(2).cloned())),
        },
        ("deepcode", Some(state)) => match deepcode_state(state) {
            None => return Ok(()),
            Some(state) => Some(status("deepcode", state, args.get(2).cloned())),
        },
        // Claude Code and Codex hooks: the payload names the event, as does
        // the argument Haze installs for Codex and Gemini.
        _ => {
            let mut input = String::new();
            let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
            let mut payload: serde_json::Value =
                serde_json::from_str(&input).unwrap_or_else(|_| serde_json::json!({}));
            if let Some(limit) = parse_limits(agent, &payload, now_ms()) {
                let _ = save_agent_limit(limit);
            }
            if let (Some(event), Some(obj)) = (arg, payload.as_object_mut()) {
                obj.insert("hook_event_name".into(), event.into());
            }
            let event = payload
                .get("hook_event_name")
                .and_then(|e| e.as_str())
                .unwrap_or("")
                .to_string();
            if matches!(event.as_str(), "UserPromptSubmit" | "BeforeAgent") {
                let text = payload.get("prompt").and_then(|p| p.as_str()).map(str::to_string);
                prompt_in = payload
                    .get("cwd")
                    .and_then(|c| c.as_str())
                    .map(PathBuf::from)
                    .or_else(|| std::env::current_dir().ok())
                    .map(|dir| (dir, text));
            }
            // Antigravity's first model call of a turn carries the prompt.
            if agent == "antigravity"
                && event == "PreInvocation"
                && payload.get("invocationNum").and_then(|n| n.as_u64()) == Some(0)
            {
                let text = payload.get("lastUserInput").and_then(|p| p.as_str()).map(str::to_string);
                prompt_in = payload
                    .get("workspacePaths")
                    .and_then(|w| w.as_array())
                    .and_then(|w| w.first())
                    .and_then(|c| c.as_str())
                    .map(PathBuf::from)
                    .or_else(|| std::env::current_dir().ok())
                    .map(|dir| (dir, text));
            }
            if event == "PermissionRequest" && matches!(agent, "claude" | "codex") {
                permission_request = Some(payload.clone());
            }
            let state = match agent {
                "gemini" => gemini_state(&event, &payload),
                "antigravity" => antigravity_state(&event, &payload),
                _ => claude_state(&payload),
            };
            // Claude Code, Codex and Command Code name their conversation in every payload.
            let session_id = payload
                .get("session_id")
                .and_then(|v| v.as_str())
                .filter(|v| is_session_id(v))
                .map(str::to_string);
            match state {
                None => return Ok(()),
                Some(None) => None,
                Some(Some((state, message))) => Some(AgentStatus {
                    session_id: matches!(agent, "claude" | "codex" | "commandcode")
                        .then_some(session_id)
                        .flatten(),
                    ..status(agent, state, message)
                }),
            }
        }
    };
    // Only talk to a host that is already running; a hook must not start one.
    let sent = Stream::connect(socket_name()?).and_then(|mut stream| {
        write_frame(
            &mut stream,
            &ClientMsg {
                req: 0,
                body: Request::Agent { id: id.clone(), status },
            },
        )
    });
    // After the state, so the badge does not wait for the snapshot.
    if let Some((dir, prompt)) = prompt_in {
        let _ = checkpoint_turn(&dir, agent, prompt.as_deref());
    }
    // After the state too: the badge shows waiting while the phone decides.
    if let Some(payload) = permission_request {
        ask_phone(agent, &payload, Some(&id));
    }
    Ok(sent?)
}

/// Asks the phone when remote approval is on (and you are away), and prints
/// the decision for the agent; nothing printed lets it ask in the terminal.
fn ask_phone(agent: &str, payload: &serde_json::Value, terminal: Option<&str>) {
    if let Some(decision) = crate::remote::ask(agent, payload, terminal) {
        println!("{}", crate::remote::decision_output(&decision));
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Auto checkpoints a repository keeps: enough to look a few prompts back.
const AUTO_CHECKPOINTS: usize = 10;

/// The hook runs in its own process, so the setting is a marker file (present
/// = on) rather than UI state. Off by default.
fn auto_checkpoint_on_marker() -> Result<PathBuf> {
    Ok(home()?.join(".haze").join("auto-checkpoint"))
}

pub fn auto_checkpoints_enabled() -> bool {
    auto_checkpoint_on_marker().is_ok_and(|m| m.exists())
}

pub fn set_auto_checkpoints(on: bool) -> Result<()> {
    let marker = auto_checkpoint_on_marker()?;
    if on {
        if let Some(dir) = marker.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&marker, b"")?;
    } else {
        match std::fs::remove_file(&marker) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

/// Snapshots the agent's repository as it gets a prompt, so the Commit window
/// can show what that turn changed.
fn checkpoint_turn(dir: &Path, agent: &str, prompt: Option<&str>) -> Result<()> {
    if !auto_checkpoints_enabled() {
        return Ok(());
    }
    let root = crate::git_ops::toplevel(dir)?;
    // A home folder kept in git (dotfiles) would snapshot everything under it.
    if dirs::home_dir().is_some_and(|home| same_dir(&home, &root)) || root.parent().is_none() {
        return Ok(());
    }
    let name = match agent {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "gemini" => "Gemini CLI",
        "antigravity" => "Antigravity",
        "commandcode" => "Command Code",
        other => other,
    };
    crate::git_ops::auto_checkpoint(&root, &checkpoint_label(name, prompt), AUTO_CHECKPOINTS)?;
    Ok(())
}

/// "Claude Code: fix the login bug": the prompt's first line, cut short.
fn checkpoint_label(name: &str, prompt: Option<&str>) -> String {
    let line = prompt
        .and_then(|p| p.lines().map(str::trim).find(|l| !l.is_empty()))
        .unwrap_or("");
    if line.is_empty() {
        return format!("{name} prompt");
    }
    let mut short: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        short.push('…');
    }
    format!("{name}: {short}")
}

/// The id is typed into a shell to resume the conversation, so it must be
/// plain: letters, digits, dashes and underscores only.
fn is_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn status(agent: &str, state: &str, message: Option<String>) -> AgentStatus {
    AgentStatus {
        agent: agent.into(),
        state: state.into(),
        message: message.map(|m| m.chars().take(200).collect()),
        at: now_ms(),
        checks: Vec::new(),
        session_id: None,
    }
}

// ---------------------------------------------------------------- install

#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HookStatus {
    pub installed: bool,
    /// Installed, but by another Haze executable or an older Haze (fewer events).
    pub stale: bool,
    pub config_path: String,
    /// Why it cannot be installed automatically.
    pub conflict: Option<String>,
}

fn exe() -> Result<String> {
    Ok(std::env::current_exe()?.to_string_lossy().into_owned())
}

fn home() -> Result<PathBuf> {
    dirs::home_dir().context("no home directory")
}

fn claude_settings_path() -> Result<PathBuf> {
    Ok(home()?.join(".claude").join("settings.json"))
}

pub(crate) fn codex_home() -> Result<PathBuf> {
    match std::env::var_os("CODEX_HOME") {
        Some(dir) => Ok(PathBuf::from(dir)),
        None => Ok(home()?.join(".codex")),
    }
}

fn gemini_settings_path() -> Result<PathBuf> {
    Ok(home()?.join(".gemini").join("settings.json"))
}

fn antigravity_hooks_path() -> Result<PathBuf> {
    Ok(home()?.join(".gemini").join("config").join("hooks.json"))
}

fn antigravity_cli_settings_path() -> Result<PathBuf> {
    Ok(home()?.join(".gemini").join("antigravity-cli").join("settings.json"))
}

fn commandcode_settings_path() -> Result<PathBuf> {
    Ok(home()?.join(".commandcode").join("settings.json"))
}

fn deepcode_settings_path() -> Result<PathBuf> {
    Ok(home()?.join(".deepcode").join("settings.json"))
}

/// OpenCode loads every file in its global plugins directory at startup.
fn opencode_plugin_path() -> Result<PathBuf> {
    let config = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => home()?.join(".config"),
    };
    Ok(config.join("opencode").join("plugins").join("haze.js"))
}

fn quoted(exe: &str) -> String {
    format!("\"{}\"", exe.replace('"', "\\\""))
}

pub fn claude_command(exe: &str) -> String {
    format!("{} {HOOK_FLAG} claude", quoted(exe))
}

/// Codex and Gemini hooks name their event on the command line.
fn event_command(exe: &str, agent: &str, event: &str) -> String {
    format!("{} {HOOK_FLAG} {agent} {event}", quoted(exe))
}

/// Where an agent's hooks go and what they run. Claude Code, Codex
/// (`hooks.json`), Gemini CLI and Command Code (`settings.json`) share one layout:
/// `{"hooks": {"<Event>": [{"hooks": [{"type": "command", "command": …}]}]}}`.
struct HookFile {
    path: PathBuf,
    events: &'static [&'static str],
    command: Box<dyn Fn(&str) -> String>,
    /// In the agent's unit (seconds for Claude, Codex and Command Code, milliseconds for Gemini).
    timeout: u64,
}

fn hook_file(agent: &str, exe: &str) -> Result<HookFile> {
    let exe = exe.to_string();
    Ok(match agent {
        "claude" => HookFile {
            path: claude_settings_path()?,
            events: CLAUDE_EVENTS,
            command: Box::new(move |_| claude_command(&exe)),
            timeout: 10,
        },
        "codex" => HookFile {
            path: codex_home()?.join("hooks.json"),
            events: CODEX_EVENTS,
            command: Box::new(move |e| event_command(&exe, "codex", e)),
            timeout: 10,
        },
        "gemini" => HookFile {
            path: gemini_settings_path()?,
            events: GEMINI_EVENTS,
            command: Box::new(move |e| event_command(&exe, "gemini", e)),
            timeout: 10_000,
        },
        "commandcode" => HookFile {
            path: commandcode_settings_path()?,
            events: COMMANDCODE_EVENTS,
            command: Box::new(move |e| event_command(&exe, "commandcode", e)),
            timeout: 10,
        },
        other => bail!("unknown agent {other}"),
    })
}

fn is_ours(hook: &serde_json::Value) -> bool {
    hook.get("command")
        .and_then(|c| c.as_str())
        .is_some_and(|c| c.contains(HOOK_FLAG))
}

/// Removes Haze's hook groups from a settings document.
fn strip_hooks(settings: &mut serde_json::Value) {
    if let Some(obj) = settings.as_object_mut() {
        if obj.get("statusLine").is_some_and(is_ours) {
            obj.remove("statusLine");
        }
    }
    let Some(hooks) = settings.get_mut("hooks").and_then(|h| h.as_object_mut()) else {
        return;
    };
    for groups in hooks.values_mut() {
        if let Some(list) = groups.as_array_mut() {
            list.retain(|g| {
                !g.get("hooks")
                    .and_then(|h| h.as_array())
                    .is_some_and(|hs| hs.iter().any(is_ours))
            });
        }
    }
    hooks.retain(|_, v| v.as_array().is_none_or(|a| !a.is_empty()));
}

fn install_status_line_in(settings: &mut serde_json::Value, command: &str, antigravity: bool) -> bool {
    if !settings.is_object() {
        *settings = serde_json::json!({});
    }
    let obj = settings.as_object_mut().unwrap();
    if let Some(existing) = obj.get("statusLine") {
        if !existing.is_null() && !is_ours(existing) {
            return false;
        }
    }
    let entry = if antigravity {
        serde_json::json!({
            "type": "command",
            "command": command,
            "enabled": true,
            "padding": 0,
            "stack_with_default": true
        })
    } else {
        serde_json::json!({
            "type": "command",
            "command": command
        })
    };
    if obj.get("statusLine") == Some(&entry) {
        return false;
    }
    obj.insert("statusLine".into(), entry);
    true
}

fn install_hooks_in(
    settings: &mut serde_json::Value,
    events: &[&str],
    command: &dyn Fn(&str) -> String,
    timeout: u64,
) {
    strip_hooks(settings);
    if !settings.is_object() {
        *settings = serde_json::json!({});
    }
    let hooks = settings
        .as_object_mut()
        .unwrap()
        .entry("hooks")
        .or_insert_with(|| serde_json::json!({}));
    if !hooks.is_object() {
        *hooks = serde_json::json!({});
    }
    for e in events {
        let list = hooks
            .as_object_mut()
            .unwrap()
            .entry(*e)
            .or_insert_with(|| serde_json::json!([]));
        if let Some(arr) = list.as_array_mut() {
            arr.push(serde_json::json!({ "hooks": [{ "type": "command", "command": command(e), "timeout": event_timeout(e, timeout) }] }));
        }
    }
}

/// A permission request may wait for an answer from the phone (see `remote`);
/// the agents that have one (Claude Code, Codex) count it in seconds.
fn event_timeout(event: &str, timeout: u64) -> u64 {
    if event == "PermissionRequest" {
        crate::remote::APPROVAL_HOOK_TIMEOUT
    } else {
        timeout
    }
}

/// Haze's permission request hooks wait long enough for the phone (an older
/// Haze installed them with the short timeout of the other events).
fn approval_timeouts_ok(settings: &serde_json::Value) -> bool {
    settings
        .get("hooks")
        .and_then(|h| h.get("PermissionRequest"))
        .and_then(|g| g.as_array())
        .into_iter()
        .flatten()
        .filter_map(|g| g.get("hooks").and_then(|h| h.as_array()))
        .flatten()
        .filter(|h| is_ours(h))
        .all(|h| h.get("timeout").and_then(|t| t.as_u64()).unwrap_or(0) >= crate::remote::APPROVAL_HOOK_TIMEOUT)
}

pub fn install_claude_in(settings: &mut serde_json::Value, command: &str) {
    install_hooks_in(settings, CLAUDE_EVENTS, &|_| command.to_string(), 10);
}

/// Haze's commands per event in a settings document.
fn our_commands(settings: &serde_json::Value) -> Vec<(String, String)> {
    let Some(hooks) = settings.get("hooks").and_then(|h| h.as_object()) else {
        return Vec::new();
    };
    hooks
        .iter()
        .flat_map(|(event, groups)| {
            groups
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|g| g.get("hooks").and_then(|h| h.as_array()))
                .flatten()
                .filter(|h| is_ours(h))
                .filter_map(move |h| Some((event.clone(), h.get("command")?.as_str()?.to_string())))
        })
        .collect()
}

/// Installed, and whether every event runs this Haze's command.
fn hooks_state(settings: &serde_json::Value, file: &HookFile) -> (bool, bool) {
    let ours = our_commands(settings);
    let complete = approval_timeouts_ok(settings)
        && ours.len() == file.events.len()
        && file.events.iter().all(|e| {
            ours.iter()
                .any(|(ev, cmd)| ev == e && *cmd == (file.command)(e))
        });
    (!ours.is_empty(), complete)
}

fn read_json(path: &Path) -> Result<serde_json::Value> {
    match std::fs::read_to_string(path) {
        Ok(t) if !t.trim().is_empty() => serde_json::from_str(&t)
            .with_context(|| format!("{} is not valid JSON", path.display())),
        Ok(_) => Ok(serde_json::json!({})),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::json!({})),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn write_with_backup(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let backup = path.with_extension(format!(
        "{}.haze-backup",
        path.extension().and_then(|e| e.to_str()).unwrap_or("bak")
    ));
    if path.exists() && !backup.exists() {
        std::fs::copy(path, &backup)?;
    }
    std::fs::write(path, text)?;
    Ok(())
}

// Antigravity: `hooks.json` maps a hook name to its events. Haze owns one
// entry; tool events take `{matcher, hooks}` groups, the others a handler list.

fn antigravity_entry(exe: &str) -> serde_json::Value {
    let handler = |e: &str| {
        serde_json::json!({ "type": "command", "command": event_command(exe, "antigravity", e), "timeout": 10 })
    };
    let mut entry = serde_json::Map::new();
    for e in ANTIGRAVITY_EVENTS {
        let value = if *e == "PostToolUse" {
            serde_json::json!([{ "matcher": "*", "hooks": [handler(e)] }])
        } else {
            serde_json::json!([handler(e)])
        };
        entry.insert((*e).into(), value);
    }
    serde_json::Value::Object(entry)
}

fn antigravity_is_ours(entry: &serde_json::Value) -> bool {
    entry.as_object().is_some_and(|o| {
        o.values().filter_map(|v| v.as_array()).flatten().any(|item| {
            is_ours(item)
                || item
                    .get("hooks")
                    .and_then(|h| h.as_array())
                    .is_some_and(|hs| hs.iter().any(is_ours))
        })
    })
}

fn install_antigravity_in(settings: &mut serde_json::Value, exe: &str) -> Result<()> {
    if !settings.is_object() {
        bail!("hooks.json is not a JSON object");
    }
    let obj = settings.as_object_mut().unwrap();
    obj.retain(|_, v| !antigravity_is_ours(v));
    obj.insert(ANTIGRAVITY_ENTRY.into(), antigravity_entry(exe));
    Ok(())
}

fn uninstall_antigravity_in(settings: &mut serde_json::Value) -> bool {
    let Some(obj) = settings.as_object_mut() else {
        return false;
    };
    let before = obj.len();
    obj.retain(|_, v| !antigravity_is_ours(v));
    obj.len() != before
}

// Codex `notify`: older Codex versions have no lifecycle hooks, only this.

fn codex_notify(doc: &toml_edit::DocumentMut) -> Vec<String> {
    doc.get("notify")
        .and_then(|n| n.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn read_codex_config() -> Result<(PathBuf, toml_edit::DocumentMut)> {
    let path = codex_home()?.join("config.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let doc = text.parse().context("config.toml is not valid TOML")?;
    Ok((path, doc))
}

// OpenCode: a plugin that reports its session events.

const OPENCODE_MARK: &str = "Installed by Haze";

pub fn opencode_plugin(exe: &str) -> String {
    let exe = serde_json::to_string(exe).unwrap_or_default();
    format!(
        r#"// {OPENCODE_MARK}: reports OpenCode's state to the Haze terminal it runs in.
// Remove it from Haze's Settings, or delete this file.
import {{ spawn, spawnSync }} from "node:child_process";

const HAZE = {exe};
const args = (state, message) => ["{HOOK_FLAG}", "opencode", state, ...(message ? [String(message).slice(0, 200)] : [])];

// Reports this process's sessions; None outside a Haze terminal.
const watch = () => {{
  if (!process.env.HAZE_TERMINAL_ID) return null;
  let last = null;
  const report = (state, message) => {{
    if (state === last && !message) return;
    last = state;
    try {{
      spawn(HAZE, args(state, message), {{ stdio: "ignore" }}).on("error", () => {{}});
    }} catch {{}}
  }};
  process.on("exit", () => {{
    try {{
      spawnSync(HAZE, args("clear"), {{ stdio: "ignore", timeout: 2000 }});
    }} catch {{}}
  }});
  report("idle");
  // Sessions at work; a subagent's session finishing must not mark its parent done.
  const busy = new Set();
  const settle = (id) => {{
    busy.delete(id);
    if (!busy.size) report("done");
  }};
  // OpenCode 2 puts the payload in `data`, OpenCode 1 in `properties`.
  return (event) => {{
    const p = event.data ?? event.properties ?? {{}};
    switch (event.type) {{
      case "session.execution.started":
        busy.add(p.sessionID);
        report("working");
        break;
      case "session.execution.succeeded":
      case "session.execution.interrupted":
        settle(p.sessionID);
        break;
      case "session.execution.failed":
        busy.delete(p.sessionID);
        report("error", p.error?.message);
        break;
      case "session.status": {{
        const type = p.status?.type;
        if (type === "busy" || type === "retry") busy.add(p.sessionID);
        else if (type === "idle") busy.delete(p.sessionID);
        else break;
        report(busy.size ? "working" : "done");
        break;
      }}
      case "session.idle":
        settle(p.sessionID);
        break;
      case "permission.asked":
      case "permission.updated":
        report("waiting", "Waiting for permission");
        break;
      // Questions: forms in OpenCode 2 (also MCP elicitations), question events in OpenCode 1.
      case "form.created":
        report("waiting", p.form?.fields?.[0]?.description ?? p.form?.title ?? "Waiting for your answer");
        break;
      case "question.asked":
        report("waiting", p.questions?.[0]?.question ?? "Waiting for your answer");
        break;
      case "permission.replied":
      case "form.replied":
      case "form.cancelled":
      case "question.replied":
      case "question.rejected":
        report(busy.size ? "working" : "done");
        break;
      case "session.error":
        report("error", p.error?.data?.message ?? p.error?.name);
        break;
    }}
  }};
}};

export default {{
  id: "haze.status",
  // OpenCode 2.
  setup: (api) => {{
    const onEvent = watch();
    if (onEvent) api.event.subscribe(onEvent);
  }},
  // OpenCode 1.
  server: async () => {{
    const onEvent = watch();
    return onEvent ? {{ event: async ({{ event }}) => onEvent(event) }} : {{}};
  }},
}};
"#
    )
}

// Deep Code: `notify` points at Haze, and `env.HAZE_AGENT_HOOK` says which
// agent the notification is for (the executable runs with no arguments).

fn deepcode_notify(settings: &serde_json::Value) -> String {
    settings
        .get("notify")
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn deepcode_marker(settings: &serde_json::Value) -> String {
    settings
        .get("env")
        .and_then(|e| e.get(DEEPCODE_ENV))
        .and_then(|m| m.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Whether `path` names a Haze executable. A notify left by another Haze
/// install (the app moved, or a dev build) is ours to replace; a user's own
/// notify program is not, even if our marker is still there.
fn looks_like_haze(path: &str) -> bool {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("haze") || n.eq_ignore_ascii_case("haze.exe"))
}

fn install_deepcode_in(settings: &mut serde_json::Value, me: &str) -> Result<()> {
    if !settings.is_object() {
        bail!("settings is not a JSON object");
    }
    let notify = deepcode_notify(settings);
    let marker = deepcode_marker(settings);
    let ours = notify == me || (marker == "deepcode" && looks_like_haze(&notify));
    if !notify.is_empty() && !ours {
        bail!("notify is already set to {notify}");
    }
    if !marker.is_empty() && marker != "deepcode" {
        bail!("env.{DEEPCODE_ENV} is already set to {marker}");
    }
    let obj = settings.as_object_mut().unwrap();
    obj.insert("notify".into(), serde_json::Value::String(me.into()));
    let env = obj.entry("env").or_insert_with(|| serde_json::json!({}));
    if env.is_null() {
        *env = serde_json::json!({});
    }
    if !env.is_object() {
        bail!("env is not a JSON object");
    }
    env.as_object_mut().unwrap().insert(
        DEEPCODE_ENV.into(),
        serde_json::Value::String("deepcode".into()),
    );
    Ok(())
}

fn uninstall_deepcode_in(settings: &mut serde_json::Value, me: &str) -> bool {
    if !settings.is_object() {
        return false;
    }
    let notify = deepcode_notify(settings);
    let marker = deepcode_marker(settings);
    let obj = settings.as_object_mut().unwrap();
    let mut changed = false;
    // The marker also covers a notify path from an older Haze executable.
    if notify == me || (marker == "deepcode" && looks_like_haze(&notify)) {
        obj.remove("notify");
        changed = true;
    }
    if marker == "deepcode" {
        let mut empty = false;
        if let Some(env) = obj.get_mut("env").and_then(|e| e.as_object_mut()) {
            env.remove(DEEPCODE_ENV);
            empty = env.is_empty();
            changed = true;
        }
        if empty {
            obj.remove("env");
        }
    }
    changed
}

pub fn status_of(agent: &str) -> Result<HookStatus> {
    let me = exe()?;
    match agent {
        "claude" | "gemini" | "commandcode" => {
            let file = hook_file(agent, &me)?;
            let (installed, complete) = hooks_state(&read_json(&file.path)?, &file);
            Ok(HookStatus {
                installed,
                stale: installed && !complete,
                config_path: file.path.to_string_lossy().into_owned(),
                conflict: None,
            })
        }
        "antigravity" => {
            let path = antigravity_hooks_path()?;
            let settings = read_json(&path)?;
            let ours: Vec<&serde_json::Value> = settings
                .as_object()
                .into_iter()
                .flat_map(|o| o.values())
                .filter(|v| antigravity_is_ours(v))
                .collect();
            Ok(HookStatus {
                installed: !ours.is_empty(),
                stale: !ours.is_empty()
                    && !(ours.len() == 1 && settings.get(ANTIGRAVITY_ENTRY) == Some(&antigravity_entry(&me))),
                config_path: path.to_string_lossy().into_owned(),
                conflict: None,
            })
        }
        "codex" => {
            let file = hook_file("codex", &me)?;
            let (hooks, complete) = hooks_state(&read_json(&file.path)?, &file);
            let (_, doc) = read_codex_config()?;
            let notify = codex_notify(&doc);
            let ours = notify.iter().any(|a| a == HOOK_FLAG);
            Ok(HookStatus {
                installed: hooks || ours,
                // Installed by an older Haze (notify only), or by another Haze.
                stale: (hooks || ours) && (!complete || (ours && notify.first() != Some(&me))),
                config_path: file.path.to_string_lossy().into_owned(),
                conflict: None,
            })
        }
        "opencode" => {
            let path = opencode_plugin_path()?;
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let installed = text.contains(OPENCODE_MARK);
            Ok(HookStatus {
                installed,
                stale: installed && text != opencode_plugin(&me),
                config_path: path.to_string_lossy().into_owned(),
                conflict: (!text.is_empty() && !installed)
                    .then(|| format!("{} is not Haze's plugin", path.display())),
            })
        }
        "deepcode" => {
            let path = deepcode_settings_path()?;
            let settings = read_json(&path)?;
            let notify = deepcode_notify(&settings);
            let marker = deepcode_marker(&settings);
            let installed = notify == me || marker == "deepcode";
            // A notify path from an older Haze is stale, not a conflict.
            let ours = notify == me || (marker == "deepcode" && looks_like_haze(&notify));
            let conflict = if !notify.is_empty() && !ours {
                Some(format!(
                    "{} already sets notify to {notify}",
                    path.display()
                ))
            } else if !marker.is_empty() && marker != "deepcode" {
                Some(format!(
                    "{} already sets env.{DEEPCODE_ENV} to {marker}",
                    path.display()
                ))
            } else {
                None
            };
            Ok(HookStatus {
                installed,
                stale: installed && !(notify == me && marker == "deepcode"),
                config_path: path.to_string_lossy().into_owned(),
                conflict,
            })
        }
        other => bail!("unknown agent {other}"),
    }
}

pub fn install(agent: &str) -> Result<HookStatus> {
    let me = exe()?;
    match agent {
        "claude" | "codex" | "gemini" | "commandcode" => {
            let file = hook_file(agent, &me)?;
            let mut settings = read_json(&file.path)?;
            install_hooks_in(&mut settings, file.events, &*file.command, file.timeout);
            if agent == "claude" {
                install_status_line_in(
                    &mut settings,
                    &event_command(&me, "claude", "StatusLine"),
                    false,
                );
            }
            write_with_backup(
                &file.path,
                &(serde_json::to_string_pretty(&settings)? + "\n"),
            )?;
            if agent == "codex" {
                // Also `notify`, for Codex versions without lifecycle hooks, unless
                // the user runs a program of their own there.
                let (path, mut doc) = read_codex_config()?;
                let notify = codex_notify(&doc);
                if notify.is_empty() || notify.iter().any(|a| a == HOOK_FLAG) {
                    let mut arr = toml_edit::Array::new();
                    for a in [me.as_str(), HOOK_FLAG, "codex"] {
                        arr.push(a);
                    }
                    // `notify` must be a top-level key, so insert it before any table.
                    doc.insert("notify", toml_edit::value(arr));
                    write_with_backup(&path, &doc.to_string())?;
                }
            }
        }
        "antigravity" => {
            let path = antigravity_hooks_path()?;
            let mut settings = read_json(&path)?;
            install_antigravity_in(&mut settings, &me)
                .with_context(|| format!("{} was not changed", path.display()))?;
            write_with_backup(&path, &(serde_json::to_string_pretty(&settings)? + "\n"))?;
            if let Ok(cli_path) = antigravity_cli_settings_path() {
                if let Ok(mut cli_settings) = read_json(&cli_path) {
                    if install_status_line_in(
                        &mut cli_settings,
                        &event_command(&me, "antigravity", "StatusLine"),
                        true,
                    ) {
                        let _ = write_with_backup(
                            &cli_path,
                            &(serde_json::to_string_pretty(&cli_settings).unwrap_or_default() + "\n"),
                        );
                    }
                }
            }
        }
        "opencode" => {
            let path = opencode_plugin_path()?;
            if let Some(c) = status_of("opencode")?.conflict {
                bail!("{c}; not changed");
            }
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, opencode_plugin(&me))?;
        }
        "deepcode" => {
            let path = deepcode_settings_path()?;
            let mut settings = read_json(&path)?;
            install_deepcode_in(&mut settings, &me)
                .with_context(|| format!("{} was not changed", path.display()))?;
            write_with_backup(&path, &(serde_json::to_string_pretty(&settings)? + "\n"))?;
        }
        other => bail!("unknown agent {other}"),
    }
    status_of(agent)
}

pub fn uninstall(agent: &str) -> Result<HookStatus> {
    let me = exe()?;
    match agent {
        "claude" | "codex" | "gemini" | "commandcode" => {
            let file = hook_file(agent, &me)?;
            if file.path.exists() {
                let mut settings = read_json(&file.path)?;
                let has_status_line = settings.get("statusLine").is_some_and(is_ours);
                if !our_commands(&settings).is_empty() || has_status_line {
                    strip_hooks(&mut settings);
                    write_with_backup(
                        &file.path,
                        &(serde_json::to_string_pretty(&settings)? + "\n"),
                    )?;
                }
            }
            if agent == "codex" {
                let (path, mut doc) = read_codex_config()?;
                if codex_notify(&doc).iter().any(|a| a == HOOK_FLAG) {
                    doc.remove("notify");
                    write_with_backup(&path, &doc.to_string())?;
                }
            }
        }
        "antigravity" => {
            let path = antigravity_hooks_path()?;
            if path.exists() {
                let mut settings = read_json(&path)?;
                if uninstall_antigravity_in(&mut settings) {
                    write_with_backup(&path, &(serde_json::to_string_pretty(&settings)? + "\n"))?;
                }
            }
            if let Ok(cli_path) = antigravity_cli_settings_path() {
                if cli_path.exists() {
                    if let Ok(mut cli_settings) = read_json(&cli_path) {
                        if cli_settings.get("statusLine").is_some_and(is_ours) {
                            if let Some(obj) = cli_settings.as_object_mut() {
                                obj.remove("statusLine");
                                let _ = write_with_backup(
                                    &cli_path,
                                    &(serde_json::to_string_pretty(&cli_settings).unwrap_or_default()
                                        + "\n"),
                                );
                            }
                        }
                    }
                }
            }
        }
        "opencode" => {
            let path = opencode_plugin_path()?;
            if status_of("opencode")?.installed {
                std::fs::remove_file(&path)?;
            }
        }
        "deepcode" => {
            let path = deepcode_settings_path()?;
            if path.exists() {
                let mut settings = read_json(&path)?;
                if uninstall_deepcode_in(&mut settings, &me) {
                    write_with_backup(&path, &(serde_json::to_string_pretty(&settings)? + "\n"))?;
                }
            }
        }
        other => bail!("unknown agent {other}"),
    }
    status_of(agent)
}

// --- AI Rate Limit Tracking (5h / 7d) ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LimitWindow {
    pub used_percent: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentLimit {
    pub agent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<LimitWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seven_day: Option<LimitWindow>,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn agent_limits_path() -> Result<PathBuf> {
    Ok(home()?.join(".haze/agent-limits.json"))
}

fn normalize_window(mut win: LimitWindow, _now_ms: u64) -> LimitWindow {
    win.used_percent = win.used_percent.clamp(0.0, 100.0);
    win
}

/// Parses a reset timestamp from seconds, milliseconds, or ISO-8601 into Unix milliseconds.
fn parse_timestamp_ms(val: &serde_json::Value) -> Option<u64> {
    if let Some(n) = val.as_u64() {
        if n == 0 {
            return None;
        }
        // Heuristic: values under 1e11 are seconds; 1e11+ are milliseconds.
        return Some(if n < 100_000_000_000 { n * 1000 } else { n });
    }
    if let Some(f) = val.as_f64() {
        if !f.is_finite() || f <= 0.0 {
            return None;
        }
        return Some(if f < 100_000_000_000.0 {
            (f * 1000.0).round() as u64
        } else {
            f.round() as u64
        });
    }
    if let Some(s) = val.as_str() {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        if let Ok(n) = s.parse::<u64>() {
            return Some(if n < 100_000_000_000 { n * 1000 } else { n });
        }
        return parse_iso8601_ms(s);
    }
    None
}

/// Minimal RFC3339 / ISO-8601 timestamp parser returning Unix epoch in milliseconds.
fn parse_iso8601_ms(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.len() < 19 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    if s.as_bytes().get(4) != Some(&b'-') {
        return None;
    }
    let month: i64 = s.get(5..7)?.parse().ok()?;
    if s.as_bytes().get(7) != Some(&b'-') {
        return None;
    }
    let day: i64 = s.get(8..10)?.parse().ok()?;
    let sep = *s.as_bytes().get(10)?;
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    if s.as_bytes().get(13) != Some(&b':') {
        return None;
    }
    let min: i64 = s.get(14..16)?.parse().ok()?;
    if s.as_bytes().get(16) != Some(&b':') {
        return None;
    }
    let sec: i64 = s.get(17..19)?.parse().ok()?;

    let mut rest = &s[19..];
    let mut millis: i64 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let frac = &after_dot[..digits_len];
        if !frac.is_empty() {
            let mut m_str = frac.chars().take(3).collect::<String>();
            while m_str.len() < 3 {
                m_str.push('0');
            }
            millis = m_str.parse().unwrap_or(0);
        }
        rest = &after_dot[digits_len..];
    }

    let mut offset_secs: i64 = 0;
    let rest = rest.trim();
    if !rest.is_empty() && rest != "Z" && rest != "z" {
        let sign = match rest.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let tz = &rest[1..];
        let (tz_h, tz_m) = if let Some((h, m)) = tz.split_once(':') {
            (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?)
        } else if tz.len() == 4 {
            (tz[0..2].parse::<i64>().ok()?, tz[2..4].parse::<i64>().ok()?)
        } else if tz.len() == 2 {
            (tz.parse::<i64>().ok()?, 0)
        } else {
            return None;
        };
        offset_secs = sign * (tz_h * 3600 + tz_m * 60);
    }

    let days = days_from_civil(year, month, day)?;
    let total_secs = days * 86_400 + hour * 3600 + min * 60 + sec - offset_secs;
    if total_secs <= 0 {
        return None;
    }
    Some((total_secs as u64) * 1000 + (millis as u64))
}

fn days_from_civil(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

pub(crate) fn parse_window_obj(v: &serde_json::Value, now_ms: u64) -> Option<LimitWindow> {
    let obj = v.as_object()?;
    let used_percent = obj
        .get("used_percentage")
        .or_else(|| obj.get("used_percent"))
        .or_else(|| obj.get("percentUsed"))
        .or_else(|| obj.get("usedPercent"))
        .and_then(|x| x.as_f64())
        .or_else(|| {
            obj.get("remaining_fraction")
                .or_else(|| obj.get("remainingFraction"))
                .and_then(|x| x.as_f64())
                .map(|rem| (1.0 - rem.clamp(0.0, 1.0)) * 100.0)
        })?;
    if !used_percent.is_finite() {
        return None;
    }
    let resets_at = obj
        .get("resets_at")
        .or_else(|| obj.get("resetsAt"))
        .or_else(|| obj.get("reset_time"))
        .or_else(|| obj.get("resetTime"))
        .and_then(parse_timestamp_ms)
        .or_else(|| {
            obj.get("reset_in_seconds")
                .or_else(|| obj.get("resetInSeconds"))
                .and_then(|x| x.as_f64())
                .filter(|s| s.is_finite() && *s > 0.0)
                .map(|s| now_ms + (s * 1000.0).round() as u64)
        });
    Some(normalize_window(
        LimitWindow {
            used_percent,
            resets_at,
        },
        now_ms,
    ))
}

/// Extracts 5h and 7d rate limit windows from a hook or statusLine JSON payload.
pub fn parse_limits(agent: &str, payload: &serde_json::Value, now_ms: u64) -> Option<AgentLimit> {
    let canonical = match agent {
        "claude" | "codex" | "antigravity" => agent,
        _ => return None,
    };

    let mut five_hour: Option<LimitWindow> = None;
    let mut seven_day: Option<LimitWindow> = None;
    let mut label: Option<String> = payload
        .get("model")
        .and_then(|m| {
            m.as_str()
                .or_else(|| m.get("display_name").and_then(|d| d.as_str()))
                .or_else(|| m.get("id").and_then(|d| d.as_str()))
        })
        .map(str::to_string);

    // 1. Direct or nested `rate_limits` object (Claude statusLine & Codex token_count event).
    let rate_limits = payload
        .get("rate_limits")
        .or_else(|| payload.pointer("/payload/rate_limits"))
        .or_else(|| payload.pointer("/info/rate_limits"));
    if let Some(rl) = rate_limits {
        if let Some(w) = rl
            .get("five_hour")
            .or_else(|| rl.get("fiveHour"))
            .and_then(|v| parse_window_obj(v, now_ms))
        {
            five_hour = Some(w);
        }
        if let Some(w) = rl
            .get("seven_day")
            .or_else(|| rl.get("sevenDay"))
            .and_then(|v| parse_window_obj(v, now_ms))
        {
            seven_day = Some(w);
        }
        for key in ["primary", "secondary"] {
            if let Some(entry) = rl.get(key) {
                if let Some(w) = parse_window_obj(entry, now_ms) {
                    let mins = entry
                        .get("window_minutes")
                        .and_then(|m| m.as_u64())
                        .unwrap_or(if key == "primary" { 300 } else { 10_080 });
                    match mins {
                        300 => five_hour = Some(w),
                        10_080 => seven_day = Some(w),
                        _ => {}
                    }
                }
            }
        }
    }

    // 2. Claude Code `rateLimits` array format (`[{ kind: "five_hour", percentUsed, resetsAt }, ...]`).
    if let Some(arr) = payload.get("rateLimits").and_then(|v| v.as_array()) {
        for item in arr {
            let Some(kind) = item.get("kind").and_then(|k| k.as_str()) else {
                continue;
            };
            if let Some(w) = parse_window_obj(item, now_ms) {
                if kind == "five_hour" || kind == "5h" {
                    five_hour = Some(w);
                } else if kind == "seven_day" || kind == "7d" || kind == "weekly" {
                    seven_day = Some(w);
                }
            }
        }
    }

    // 3. Antigravity `quota` object (`gemini-5h`, `gemini-weekly`, `3p-5h`, `3p-weekly`, ...).
    if let Some(quota) = payload.get("quota").and_then(|q| q.as_object()) {
        let model_lower = label.as_deref().unwrap_or_default().to_ascii_lowercase();
        let prefer_3p = model_lower.contains("claude")
            || model_lower.contains("sonnet")
            || model_lower.contains("opus")
            || model_lower.contains("gpt")
            || model_lower.contains("3p");

        let pick_bucket = |candidates: &[&str], suffix: &str| -> Option<LimitWindow> {
            for &k in candidates {
                if let Some(v) = quota.get(k) {
                    if let Some(w) = parse_window_obj(v, now_ms) {
                        return Some(w);
                    }
                }
            }
            let mut best: Option<LimitWindow> = None;
            for (k, v) in quota {
                if k.ends_with(suffix) {
                    if let Some(w) = parse_window_obj(v, now_ms) {
                        if best
                            .as_ref()
                            .is_none_or(|b| w.used_percent > b.used_percent)
                        {
                            best = Some(w);
                        }
                    }
                }
            }
            best
        };

        let five_candidates: &[&str] = if prefer_3p {
            &["3p-5h", "gemini-5h"]
        } else {
            &["gemini-5h", "3p-5h"]
        };
        let seven_candidates: &[&str] = if prefer_3p {
            &["3p-weekly", "3p-7d", "gemini-weekly", "gemini-7d"]
        } else {
            &["gemini-weekly", "gemini-7d", "3p-weekly", "3p-7d"]
        };

        if let Some(w) = pick_bucket(five_candidates, "-5h") {
            five_hour = Some(w);
        }
        if let Some(w) = pick_bucket(seven_candidates, "-weekly")
            .or_else(|| pick_bucket(seven_candidates, "-7d"))
        {
            seven_day = Some(w);
        }
        if label.is_none() {
            label = Some(if prefer_3p { "3P" } else { "Gemini" }.to_string());
        }
    }

    if five_hour.is_none() && seven_day.is_none() {
        return None;
    }

    Some(AgentLimit {
        agent: canonical.to_string(),
        five_hour,
        seven_day,
        updated_at: now_ms,
        source: Some("hook".into()),
        account_id: payload.get("account_id").and_then(|v| v.as_str()).map(str::to_owned),
        label,
    })
}

fn read_stored_limits(path: &Path) -> Result<Vec<AgentLimit>> {
    match std::fs::read_to_string(path) {
        // Only the first JSON value counts: a file an old racing write left with trailing
        // bytes still gives its limits, and the next save writes it clean. A file with no
        // readable list is still an error, never an empty snapshot.
        Ok(text) => match serde_json::Deserializer::from_str(&text).into_iter::<Vec<AgentLimit>>().next() {
            Some(Ok(list)) => Ok(list),
            Some(Err(e)) => Err(e.into()),
            None => Ok(Vec::new()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn merge_into_limits(list: &mut Vec<AgentLimit>, incoming: AgentLimit, now_ms: u64) {
    let mut incoming = incoming;
    incoming.five_hour = incoming.five_hour.map(|w| normalize_window(w, now_ms));
    incoming.seven_day = incoming.seven_day.map(|w| normalize_window(w, now_ms));
    if let Some(existing) = list.iter_mut().find(|x| x.agent == incoming.agent && x.account_id == incoming.account_id) {
        // A report is one snapshot: never mix windows or identities from different reports.
        if incoming.updated_at >= existing.updated_at {
            *existing = incoming;
        }
    } else {
        list.push(incoming);
    }
}

pub fn save_agent_limit(limit: AgentLimit) -> Result<Vec<AgentLimit>> {
    save_limit_at(&agent_limits_path()?, limit)
}

fn save_limit_at(path: &Path, limit: AgentLimit) -> Result<Vec<AgentLimit>> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Lock a stable file because publishing a snapshot replaces the data file.
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    lock.lock()?;

    let now_ms = now_epoch_ms();
    let mut list = read_stored_limits(path)?;
    merge_into_limits(&mut list, limit, now_ms);
    for item in &mut list {
        if let Some(w) = item.five_hour.take() {
            item.five_hour = Some(normalize_window(w, now_ms));
        }
        if let Some(w) = item.seven_day.take() {
            item.seven_day = Some(normalize_window(w, now_ms));
        }
    }
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.{}.{seq}.tmp", std::process::id()));
    let written = std::fs::write(&tmp, serde_json::to_string(&list)?).and_then(|_| std::fs::rename(&tmp, path));
    if let Err(e) = written {
        // With a name per write, a failed one would otherwise stay in ~/.haze for good.
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(list)
}

#[derive(Default)]
struct CodexCache {
    file: Option<PathBuf>,
    modified: Option<std::time::SystemTime>,
    len: u64,
    limit: Option<AgentLimit>,
}

static CODEX_CACHE: Mutex<CodexCache> = Mutex::new(CodexCache {
    file: None,
    modified: None,
    len: 0,
    limit: None,
});

fn latest_dir_entry(dir: &Path) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    entries.sort();
    entries.pop()
}

fn find_latest_codex_rollout(sessions_dir: &Path) -> Option<PathBuf> {
    let year = latest_dir_entry(sessions_dir)?;
    let month = latest_dir_entry(&year)?;
    let day = latest_dir_entry(&month)?;
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&day)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("jsonl"))
        .filter_map(|e| {
            let m = e.metadata().ok()?.modified().ok()?;
            Some((m, e.path()))
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    files.pop().map(|(_, p)| p)
}

fn parse_codex_rollout_tail(path: &Path, now_ms: u64) -> Option<AgentLimit> {
    let mut file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    let len = meta.len();
    let tail_bytes = 512 * 1024;
    if len > tail_bytes {
        let _ = file.seek(SeekFrom::End(-(tail_bytes as i64)));
    }
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let file_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(now_ms);

    for line in text.lines().rev() {
        if !line.contains("\"rate_limits\"") {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let observed_at = val.get("timestamp").and_then(parse_timestamp_ms).unwrap_or(file_ms);
        if let Some(mut limit) = parse_limits("codex", &val, observed_at) {
            limit.source = Some("session".into());
            limit.updated_at = observed_at;
            return Some(limit);
        }
    }
    None
}

pub fn read_codex_session_limits(codex_dir: &Path, now_ms: u64) -> Option<AgentLimit> {
    let sessions_dir = codex_dir.join("sessions");
    let rollout = find_latest_codex_rollout(&sessions_dir)?;
    let meta = std::fs::metadata(&rollout).ok()?;
    let modified = meta.modified().ok();
    let len = meta.len();

    if let Ok(cache) = CODEX_CACHE.lock() {
        if cache.file.as_deref() == Some(rollout.as_path())
            && cache.modified == modified
            && cache.len == len
        {
            return cache.limit.clone().map(|mut l| {
                l.five_hour = l.five_hour.map(|w| normalize_window(w, now_ms));
                l.seven_day = l.seven_day.map(|w| normalize_window(w, now_ms));
                l
            });
        }
    }

    let parsed = parse_codex_rollout_tail(&rollout, now_ms);
    if let Ok(mut cache) = CODEX_CACHE.lock() {
        cache.file = Some(rollout);
        cache.modified = modified;
        cache.len = len;
        cache.limit = parsed.clone();
    }
    parsed
}

static STATUS_LINE_ENSURED: std::sync::Once = std::sync::Once::new();

/// Ensures existing Haze hook installations also have `statusLine` configured for Claude and Antigravity.
fn ensure_status_lines_once() {
    STATUS_LINE_ENSURED.call_once(|| {
        let Ok(me) = exe() else {
            return;
        };
        if let Ok(claude_path) = claude_settings_path() {
            if claude_path.exists() {
                if let Ok(mut settings) = read_json(&claude_path) {
                    if !our_commands(&settings).is_empty()
                        && install_status_line_in(
                            &mut settings,
                            &event_command(&me, "claude", "StatusLine"),
                            false,
                        )
                    {
                        let _ = write_with_backup(
                            &claude_path,
                            &(serde_json::to_string_pretty(&settings).unwrap_or_default() + "\n"),
                        );
                    }
                }
            }
        }
        if let Ok(ag_hooks) = antigravity_hooks_path() {
            if ag_hooks.exists() {
                if let Ok(hooks_doc) = read_json(&ag_hooks) {
                    let installed = hooks_doc
                        .as_object()
                        .is_some_and(|o| o.values().any(antigravity_is_ours));
                    if installed {
                        if let Ok(cli_path) = antigravity_cli_settings_path() {
                            if let Ok(mut cli_settings) = read_json(&cli_path) {
                                if install_status_line_in(
                                    &mut cli_settings,
                                    &event_command(&me, "antigravity", "StatusLine"),
                                    true,
                                ) {
                                    let _ = write_with_backup(
                                        &cli_path,
                                        &(serde_json::to_string_pretty(&cli_settings)
                                            .unwrap_or_default()
                                            + "\n"),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    });
}

pub fn agent_limits() -> Result<Vec<AgentLimit>> {
    ensure_status_lines_once();
    let now_ms = now_epoch_ms();
    let path = agent_limits_path()?;
    let mut list = read_stored_limits(&path)?;
    for item in &mut list {
        item.five_hour = item.five_hour.take().map(|w| normalize_window(w, now_ms));
        item.seven_day = item.seven_day.take().map(|w| normalize_window(w, now_ms));
    }
    if let Ok(codex_dir) = codex_home() {
        if let Some(codex_limit) = read_codex_session_limits(&codex_dir, now_ms) {
            merge_into_limits(&mut list, codex_limit, now_ms);
        }
    }
    let order = |a: &str| match a {
        "claude" => 0,
        "codex" => 1,
        "antigravity" => 2,
        _ => 3,
    };
    list.sort_by_key(|x| order(&x.agent));
    Ok(list)
}

pub fn report_agent_limit(limit: AgentLimit) -> Result<Vec<AgentLimit>> {
    save_agent_limit(limit)?;
    agent_limits()
}

#[cfg(test)]
mod tests {
    #[test]
    fn concurrent_processes_preserve_quota_reports() {
        const CACHE_PATH: &str = "HAZE_TEST_CONCURRENT_QUOTA_PATH";
        const REPORTS: usize = 16;
        if let Some(path) = std::env::var_os(CACHE_PATH) {
            let path = PathBuf::from(path);
            for index in 0..REPORTS {
                let limit = serde_json::from_value(json!({
                    "agent": "claude",
                    "updatedAt": index,
                    "accountId": format!("{}-{index}", std::process::id()),
                    "fiveHour": { "usedPercent": index },
                })).unwrap();
                save_limit_at(&path, limit).unwrap();
            }
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-limits.json");
        let mut writers = [0, 1].map(|_| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "agent_hooks::tests::concurrent_processes_preserve_quota_reports"])
                .env(CACHE_PATH, &path)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        });
        for writer in &mut writers {
            assert!(writer.wait().unwrap().success());
        }
        assert_eq!(read_stored_limits(&path).unwrap().len(), 2 * REPORTS);
    }

    #[test]
    fn stored_limits_survive_trailing_bytes() {
        let dir = std::env::temp_dir().join(format!("haze-limits-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agent-limits.json");
        std::fs::write(&path, r#"[{"agent":"claude","updatedAt":5}]iveHour":{"usedPercent":83.0},"updatedAt":1}]"#).unwrap();
        let list = super::read_stored_limits(&path).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].agent, "claude");
        std::fs::write(&path, "garbage").unwrap();
        assert!(super::read_stored_limits(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_ids_are_plain() {
        assert!(is_session_id("9f1c2d3e-0a1b-4c5d-8e9f-001122334455"));
        assert!(!is_session_id(""));
        assert!(!is_session_id("a b"));
        assert!(!is_session_id("a;rm -rf ~"));
        assert!(!is_session_id(&"a".repeat(101)));
    }

    #[test]
    fn checkpoint_labels_carry_the_prompt_start() {
        use super::checkpoint_label as l;
        assert_eq!(l("Codex", None), "Codex prompt");
        assert_eq!(l("Codex", Some("  \n")), "Codex prompt");
        assert_eq!(l("Claude Code", Some("\nfix the bug\nmore")), "Claude Code: fix the bug");
        assert!(l("X", Some(&"a".repeat(100))).ends_with('…'));
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn maps_claude_events() {
        let st = |v: serde_json::Value| claude_state(&v).map(|s| s.map(|(st, _)| st));
        assert_eq!(
            st(json!({"hook_event_name": "UserPromptSubmit"})),
            Some(Some("working"))
        );
        assert_eq!(st(json!({"hook_event_name": "Stop"})), Some(Some("done")));
        assert_eq!(
            st(json!({"hook_event_name": "PermissionRequest"})),
            Some(Some("waiting"))
        );
        assert_eq!(
            st(
                json!({"hook_event_name": "Notification", "notification_type": "permission_prompt", "message": "Claude needs your permission to use Bash"})
            ),
            Some(Some("waiting"))
        );
        assert_eq!(
            st(
                json!({"hook_event_name": "Notification", "message": "Claude is waiting for your input"})
            ),
            Some(Some("done"))
        );
        assert_eq!(
            st(json!({"hook_event_name": "Notification", "notification_type": "auth_success"})),
            None
        );
        assert_eq!(
            st(json!({"hook_event_name": "Notification", "message": "Logged in"})),
            None
        );
        assert_eq!(st(json!({"hook_event_name": "SessionEnd"})), Some(None));
        assert_eq!(
            st(json!({"hook_event_name": "PostToolUse"})),
            Some(Some("working"))
        );
        assert_eq!(st(json!({"hook_event_name": "PreCompact"})), None);
    }

    #[test]
    fn maps_gemini_and_codex_events() {
        let gem = |e: &str, v: serde_json::Value| gemini_state(e, &v).map(|s| s.map(|(st, _)| st));
        assert_eq!(gem("BeforeAgent", json!({})), Some(Some("working")));
        assert_eq!(gem("AfterTool", json!({})), Some(Some("working")));
        assert_eq!(gem("AfterAgent", json!({})), Some(Some("done")));
        assert_eq!(
            gem(
                "Notification",
                json!({"notification_type": "ToolPermission", "message": "Allow shell?"})
            ),
            Some(Some("waiting"))
        );
        assert_eq!(
            gem("Notification", json!({"notification_type": "Other"})),
            None
        );
        assert_eq!(gem("SessionEnd", json!({})), Some(None));
        assert_eq!(gem("BeforeModel", json!({})), None);
        // Codex hooks share Claude Code's event names.
        let codex =
            |e: &str| claude_state(&json!({ "hook_event_name": e })).map(|s| s.map(|(st, _)| st));
        assert_eq!(codex("UserPromptSubmit"), Some(Some("working")));
        assert_eq!(codex("PermissionRequest"), Some(Some("waiting")));
        assert_eq!(codex("Interrupt"), Some(Some("done")));
        assert_eq!(opencode_state("working"), Some(Some("working")));
        assert_eq!(opencode_state("clear"), Some(None));
        assert_eq!(opencode_state("bogus"), None);
        // Deep Code's notify reports the end of a turn.
        assert_eq!(deepcode_state("completed"), Some("done"));
        assert_eq!(deepcode_state("failed"), Some("error"));
        assert_eq!(deepcode_state("interrupted"), None);
    }

    #[test]
    fn maps_antigravity_events_and_installs_its_entry() {
        let st = |e: &str, v: serde_json::Value| antigravity_state(e, &v).map(|s| s.map(|(st, _)| st));
        assert_eq!(st("SessionStart", json!({})), Some(Some("idle")));
        assert_eq!(st("PreInvocation", json!({})), Some(Some("working")));
        assert_eq!(st("Stop", json!({"terminationReason": "model_stop"})), Some(Some("done")));
        assert_eq!(st("Stop", json!({"terminationReason": "error"})), Some(Some("error")));
        assert_eq!(st("PostInvocation", json!({})), None);

        let mut s = json!({ "mine": { "SessionStart": [{ "command": "./init.sh" }] } });
        install_antigravity_in(&mut s, "/x/haze").unwrap();
        install_antigravity_in(&mut s, "/x/haze").unwrap();
        assert_eq!(s["mine"]["SessionStart"][0]["command"], "./init.sh");
        assert_eq!(s["haze"], antigravity_entry("/x/haze"));
        assert!(uninstall_antigravity_in(&mut s));
        assert!(s.get("haze").is_none() && s.get("mine").is_some());
        assert!(!uninstall_antigravity_in(&mut s));
    }

    #[test]
    fn installs_and_removes_deepcode_notify_keeping_user_settings() {
        let mut s = json!({
            "env": { "API_KEY": "sk" },
            "model": "deepseek-v4-pro"
        });
        install_deepcode_in(&mut s, "/x/haze").unwrap();
        assert_eq!(s["notify"], "/x/haze");
        assert_eq!(s["env"][DEEPCODE_ENV], "deepcode");
        assert_eq!(s["env"]["API_KEY"], "sk");
        assert_eq!(s["model"], "deepseek-v4-pro");
        // Reinstalling is idempotent.
        install_deepcode_in(&mut s, "/x/haze").unwrap();
        assert_eq!(s["notify"], "/x/haze");
        assert!(uninstall_deepcode_in(&mut s, "/x/haze"));
        assert!(s.get("notify").is_none());
        assert!(s["env"].get(DEEPCODE_ENV).is_none());
        assert_eq!(s["env"]["API_KEY"], "sk");
        // A notify script of the user's own is never overwritten.
        let mut s = json!({ "notify": "/usr/local/bin/notify" });
        assert!(install_deepcode_in(&mut s, "/x/haze").is_err());
        assert_eq!(s["notify"], "/usr/local/bin/notify");
        // Nor is another Haze marker.
        let mut s = json!({ "env": { "HAZE_AGENT_HOOK": "other" } });
        assert!(install_deepcode_in(&mut s, "/x/haze").is_err());
        // A notify left by an older Haze executable is ours to update and remove.
        let mut s = json!({
            "notify": "/old/haze",
            "env": { "HAZE_AGENT_HOOK": "deepcode", "KEEP": "1" }
        });
        install_deepcode_in(&mut s, "/x/haze").unwrap();
        assert_eq!(s["notify"], "/x/haze");
        assert_eq!(s["env"]["KEEP"], "1");
        let mut s = json!({
            "notify": "/old/haze",
            "env": { "HAZE_AGENT_HOOK": "deepcode" }
        });
        assert!(uninstall_deepcode_in(&mut s, "/x/haze"));
        assert!(s.get("notify").is_none());
        assert!(s.get("env").is_none());
        // An empty `env` is treated like a missing one.
        let mut s = json!({ "env": null });
        install_deepcode_in(&mut s, "/x/haze").unwrap();
        assert_eq!(s["env"][DEEPCODE_ENV], "deepcode");
        // A user notify left beside our marker is still theirs: neither an
        // install nor a removal may replace or delete it.
        let mut s = json!({
            "notify": "/usr/local/bin/notify",
            "env": { "HAZE_AGENT_HOOK": "deepcode", "KEEP": "1" }
        });
        assert!(install_deepcode_in(&mut s, "/x/haze").is_err());
        assert_eq!(s["notify"], "/usr/local/bin/notify");
        assert!(uninstall_deepcode_in(&mut s, "/x/haze"));
        assert_eq!(s["notify"], "/usr/local/bin/notify");
        assert!(s["env"].get(DEEPCODE_ENV).is_none());
        assert_eq!(s["env"]["KEEP"], "1");
    }

    #[test]
    fn event_hooks_name_their_event_and_report_stale_installs() {
        let file = HookFile {
            path: PathBuf::new(),
            events: GEMINI_EVENTS,
            command: Box::new(|e| event_command("/x/haze", "gemini", e)),
            timeout: 10_000,
        };
        let mut s = json!({ "theme": "dark" });
        assert_eq!(hooks_state(&s, &file), (false, false));
        install_hooks_in(&mut s, file.events, &*file.command, file.timeout);
        assert_eq!(s["theme"], "dark");
        assert_eq!(
            s["hooks"]["AfterAgent"][0]["hooks"][0]["command"],
            "\"/x/haze\" --agent-hook gemini AfterAgent"
        );
        assert_eq!(s["hooks"]["AfterAgent"][0]["hooks"][0]["timeout"], 10_000);
        assert_eq!(hooks_state(&s, &file), (true, true));
        // Another Haze executable, or an event missing: installed but stale.
        let other = HookFile {
            command: Box::new(|e| event_command("/y/haze", "gemini", e)),
            ..file
        };
        assert_eq!(hooks_state(&s, &other), (true, false));
        s["hooks"].as_object_mut().unwrap().remove("BeforeTool");
        assert_eq!(hooks_state(&s, &other), (true, false));
        strip_hooks(&mut s);
        assert!(s["hooks"].as_object().unwrap().is_empty());
    }

    #[test]
    fn command_code_hooks_use_claude_layout_and_events() {
        let file = HookFile {
            path: PathBuf::new(),
            events: COMMANDCODE_EVENTS,
            command: Box::new(|e| event_command("/x/haze", "commandcode", e)),
            timeout: 10,
        };
        let mut s = json!({ "model": "deepseek/deepseek-v4.1-flash", "hooks": {
            "Stop": [{ "hooks": [{ "type": "command", "command": "say done" }] }]
        } });
        install_hooks_in(&mut s, file.events, &*file.command, file.timeout);
        assert_eq!(s["model"], "deepseek/deepseek-v4.1-flash");
        // The user's own Stop hook is kept beside Haze's.
        assert_eq!(s["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        assert_eq!(
            s["hooks"]["Stop"][1]["hooks"][0]["command"],
            "\"/x/haze\" --agent-hook commandcode Stop"
        );
        assert_eq!(hooks_state(&s, &file), (true, true));
        strip_hooks(&mut s);
        assert_eq!(s["hooks"]["Stop"].as_array().unwrap().len(), 1);
        // Its payloads are Claude Code's, named by `hook_event_name`.
        let st = |e: &str| claude_state(&json!({ "hook_event_name": e })).map(|s| s.map(|(st, _)| st));
        assert_eq!(st("SessionStart"), Some(Some("idle")));
        assert_eq!(st("PreToolUse"), Some(Some("working")));
        assert_eq!(st("PostToolUse"), Some(Some("working")));
        assert_eq!(st("Stop"), Some(Some("done")));
    }

    #[test]
    fn opencode_plugin_embeds_the_executable_safely() {
        let js = opencode_plugin(r#"C:\Program Files\Haze "x"\haze.exe"#);
        assert!(js.contains(OPENCODE_MARK));
        assert!(js.contains(r#"const HAZE = "C:\\Program Files\\Haze \"x\"\\haze.exe";"#));
        assert!(js.contains("\"--agent-hook\", \"opencode\""));
        assert!(js.contains("export default {"));
        assert!(js.contains("setup: (api) =>"));
        assert!(js.contains("case \"question.asked\":"));
        assert!(js.contains("case \"form.created\":"));
    }

    #[test]
    fn installs_and_removes_claude_hooks_keeping_user_settings() {
        let mut s = json!({
            "model": "opus",
            "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "say done" }] }] }
        });
        install_claude_in(&mut s, "\"/x/haze\" --agent-hook claude");
        install_claude_in(&mut s, "\"/x/haze\" --agent-hook claude");
        assert_eq!(s["model"], "opus");
        // A permission request may wait for the phone; the others stay short.
        assert_eq!(
            s["hooks"]["PermissionRequest"][0]["hooks"][0]["timeout"],
            crate::remote::APPROVAL_HOOK_TIMEOUT
        );
        assert_eq!(s["hooks"]["Stop"][1]["hooks"][0]["timeout"], 10);
        assert!(approval_timeouts_ok(&s));
        s["hooks"]["PermissionRequest"][0]["hooks"][0]["timeout"] = json!(10);
        assert!(!approval_timeouts_ok(&s), "an older install needs an update");
        install_claude_in(&mut s, "\"/x/haze\" --agent-hook claude");
        let stop = s["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2, "user hook kept, ours added once");
        assert_eq!(s["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
        strip_hooks(&mut s);
        assert_eq!(s["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert!(s["hooks"].get("PreToolUse").is_none());
    }

    #[test]
    fn parses_claude_codex_and_antigravity_rate_limits() {
        let now = 1_776_000_000_000u64;

        // Claude statusLine format
        let claude = parse_limits(
            "claude",
            &json!({
                "model": { "display_name": "Opus 4.7" },
                "rate_limits": {
                    "five_hour": { "used_percentage": 42.5, "resets_at": 1_776_010_000u64 },
                    "seven_day": { "used_percentage": 18.0, "resets_at": 1_776_500_000u64 }
                }
            }),
            now,
        )
        .unwrap();
        assert_eq!(claude.agent, "claude");
        assert_eq!(claude.label.as_deref(), Some("Opus 4.7"));
        assert_eq!(claude.five_hour.unwrap().used_percent, 42.5);
        assert_eq!(claude.seven_day.unwrap().used_percent, 18.0);

        // Codex rollout token_count event format
        let codex = parse_limits(
            "codex",
            &json!({
                "type": "event_msg",
                "payload": {
                    "type": "token_count",
                    "rate_limits": {
                        "primary": { "used_percent": 15.0, "window_minutes": 300, "resets_at": 1_776_010_000u64 },
                        "secondary": { "used_percent": 87.0, "window_minutes": 10080, "resets_at": 1_776_500_000u64 }
                    }
                }
            }),
            now,
        )
        .unwrap();
        assert_eq!(codex.agent, "codex");
        assert_eq!(codex.five_hour.unwrap().used_percent, 15.0);
        assert_eq!(codex.seven_day.unwrap().used_percent, 87.0);

        // Antigravity statusLine quota format
        let ag = parse_limits(
            "antigravity",
            &json!({
                "model": "Gemini 3.1 Pro",
                "quota": {
                    "gemini-5h": { "remaining_fraction": 0.65, "reset_in_seconds": 3600 },
                    "gemini-weekly": { "remaining_fraction": 0.20, "reset_time": "2026-04-15T12:00:00Z" }
                }
            }),
            now,
        )
        .unwrap();
        assert_eq!(ag.agent, "antigravity");
        assert!((ag.five_hour.unwrap().used_percent - 35.0).abs() < 1e-6);
        assert!((ag.seven_day.unwrap().used_percent - 80.0).abs() < 1e-6);

        // Preserve the last observation after reset; the UI marks it as awaiting an update.
        let expired = parse_limits(
            "claude",
            &json!({
                "rate_limits": {
                    "five_hour": { "used_percentage": 95.0, "resets_at": 1_775_000_000u64 }
                }
            }),
            now,
        )
        .unwrap();
        assert_eq!(expired.five_hour.unwrap().used_percent, 95.0);
    }

    #[test]
    fn unreadable_usage_is_an_error_instead_of_an_empty_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("limits.json");
        assert!(read_stored_limits(&path).unwrap().is_empty());
        std::fs::write(&path, "broken json").unwrap();
        assert!(read_stored_limits(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "broken json");
    }

    #[test]
    fn session_reread_preserves_observation_time_and_relative_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        let observed_at = 1_776_000_000_000u64;
        std::fs::write(&path, json!({
            "timestamp": observed_at,
            "payload": { "rate_limits": { "primary": {
                "used_percent": 25.0, "window_minutes": 300, "reset_in_seconds": 60
            } } }
        }).to_string()).unwrap();
        let first = parse_codex_rollout_tail(&path, observed_at + 100_000).unwrap();
        let reread = parse_codex_rollout_tail(&path, observed_at + 200_000).unwrap();
        assert_eq!(first, reread);
        assert_eq!(first.updated_at, observed_at);
        assert_eq!(first.source.as_deref(), Some("session"));
        assert_eq!(first.five_hour.unwrap().resets_at, Some(observed_at + 60_000));
        assert!(parse_limits("codex", &json!({ "rate_limits": {
            "primary": { "used_percent": 80.0, "window_minutes": 60 }
        } }), observed_at).is_none());
    }

    #[test]
    fn quota_snapshots_do_not_mix_accounts_windows_or_older_reports() {
        let report = |account: &str, now| parse_limits("claude", &json!({
            "account_id": account,
            "rate_limits": { "five_hour": { "used_percentage": 20.0 } }
        }), now).unwrap();
        let mut first = report("a", 100);
        first.seven_day = Some(LimitWindow { used_percent: 90.0, resets_at: None });
        let mut list = vec![first];
        merge_into_limits(&mut list, report("b", 200), 200);
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].account_id.as_deref(), Some("b"));
        assert!(list[1].seven_day.is_none());
        assert_eq!(list[1].source.as_deref(), Some("hook"));
        merge_into_limits(&mut list, report("b", 150), 200);
        assert_eq!(list[1].updated_at, 200);
        merge_into_limits(&mut list, report("a", 300), 300);
        assert!(list[0].seven_day.is_none());
        let legacy: AgentLimit = serde_json::from_value(json!({ "agent": "claude", "updatedAt": 1 })).unwrap();
        assert!(legacy.source.is_none());
        assert!(legacy.account_id.is_none());
    }

    #[test]
    fn status_line_respects_user_command_and_cleans_up_ours() {
        let mut s = json!({});
        assert!(install_status_line_in(
            &mut s,
            "\"/x/haze\" --agent-hook claude StatusLine",
            false
        ));
        assert_eq!(
            s["statusLine"]["command"],
            "\"/x/haze\" --agent-hook claude StatusLine"
        );
        strip_hooks(&mut s);
        assert!(s.get("statusLine").is_none());

        let mut user_s = json!({
            "statusLine": { "type": "command", "command": "/usr/local/bin/my-status" }
        });
        assert!(!install_status_line_in(
            &mut user_s,
            "\"/x/haze\" --agent-hook claude StatusLine",
            false
        ));
        assert_eq!(user_s["statusLine"]["command"], "/usr/local/bin/my-status");
    }
}

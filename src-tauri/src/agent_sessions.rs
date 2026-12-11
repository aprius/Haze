//! What an agent conversation was about, for the banner that offers to resume
//! it after its terminal is gone: its title and last prompt, read on request
//! from the agent's own transcript (Claude Code, Codex). Haze keeps none of it.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

/// Prompts and titles are cut to this many characters.
const MAX_CHARS: usize = 300;

#[derive(Debug, Default, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    /// The conversation's name: set by the user, else the agent's own summary.
    pub title: Option<String>,
    /// The last thing the user asked.
    pub last_prompt: Option<String>,
    /// Prompts the user sent.
    pub prompts: u32,
    /// When the transcript last changed, in ms since the epoch.
    pub updated_at: Option<u64>,
}

/// The summary of `agent`'s conversation `session_id`, or `None` when its
/// transcript cannot be found.
pub fn summary(agent: &str, session_id: &str) -> Option<SessionSummary> {
    if session_id.is_empty()
        || !session_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    let home = dirs::home_dir()?;
    match agent {
        "claude" => {
            let base = std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".claude"));
            let path = find_claude_transcript(&base.join("projects"), session_id)?;
            let mut s = read_claude_transcript(&path)?;
            s.updated_at = modified_ms(&path);
            Some(s)
        }
        "codex" => {
            let base = crate::agent_hooks::codex_home().ok()?;
            let path = find_codex_rollout(&base.join("sessions"), session_id)?;
            let mut s = read_codex_rollout(&path)?;
            s.title = codex_thread_name(&base.join("session_index.jsonl"), session_id).or(s.title);
            s.updated_at = modified_ms(&path);
            Some(s)
        }
        _ => None,
    }
}

fn modified_ms(path: &Path) -> Option<u64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64)
}

/// Collapses whitespace and cuts `text` short; `None` when nothing is left.
fn clean(text: &str) -> Option<String> {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return None;
    }
    let mut short: String = flat.chars().take(MAX_CHARS).collect();
    if flat.chars().count() > MAX_CHARS {
        short.push('…');
    }
    Some(short)
}

/// Claude Code keeps `<projects>/<the folder, dashed>/<id>.jsonl`; the folder
/// is looked for rather than derived, as its spelling has changed over versions.
fn find_claude_transcript(projects: &Path, session_id: &str) -> Option<PathBuf> {
    let name = format!("{session_id}.jsonl");
    std::fs::read_dir(projects)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path().join(&name))
        .find(|p| p.is_file())
}

/// A prompt the user typed, not a tool result, a slash command's output or
/// text Claude Code inserts.
fn claude_user_text(entry: &Value) -> Option<String> {
    if entry.get("isMeta").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let content = entry.get("message")?.get("content")?;
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            if parts
                .iter()
                .any(|p| p.get("type").and_then(Value::as_str) == Some("tool_result"))
            {
                return None;
            }
            parts
                .iter()
                .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ => return None,
    };
    let t = text.trim_start();
    if t.starts_with('<') || t.starts_with("Caveat:") || t.starts_with("[Request interrupted") {
        return None;
    }
    clean(t)
}

fn read_claude_transcript(path: &Path) -> Option<SessionSummary> {
    let file = std::fs::File::open(path).ok()?;
    let (mut custom, mut ai, mut summary, mut last_prompt, mut last_user) =
        (None, None, None, None, None);
    let mut prompts = 0;
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { continue };
        // Most lines are tool traffic: parse only the kinds of interest.
        let kind = [
            "\"custom-title\"",
            "\"ai-title\"",
            "\"summary\"",
            "\"last-prompt\"",
            "\"user\"",
        ]
        .into_iter()
        .find(|k| line.contains(k));
        if kind.is_none() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let field = |name: &str| entry.get(name).and_then(Value::as_str).and_then(clean);
        match entry.get("type").and_then(Value::as_str) {
            Some("custom-title") => custom = field("customTitle").or(custom),
            Some("ai-title") => ai = field("aiTitle").or(ai),
            Some("summary") => summary = field("summary").or(summary),
            Some("last-prompt") => last_prompt = field("lastPrompt").or(last_prompt),
            Some("user") => {
                if let Some(t) = claude_user_text(&entry) {
                    prompts += 1;
                    last_user = Some(t);
                }
            }
            _ => {}
        }
    }
    Some(SessionSummary {
        title: custom.or(ai).or(summary),
        last_prompt: last_user.or(last_prompt),
        prompts,
        updated_at: None,
    })
}

/// Codex keeps `<sessions>/YYYY/MM/DD/rollout-<time>-<id>.jsonl`; newest days first.
fn find_codex_rollout(sessions: &Path, session_id: &str) -> Option<PathBuf> {
    let suffix = format!("-{session_id}.jsonl");
    let sorted_dirs = |dir: &Path| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|r| {
                r.filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v.reverse();
        v
    };
    for year in sorted_dirs(sessions) {
        for month in sorted_dirs(&year) {
            for day in sorted_dirs(&month) {
                let found = std::fs::read_dir(&day)
                    .ok()?
                    .filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .find(|p| {
                        p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.ends_with(&suffix))
                    });
                if found.is_some() {
                    return found;
                }
            }
        }
    }
    None
}

fn read_codex_rollout(path: &Path) -> Option<SessionSummary> {
    let file = std::fs::File::open(path).ok()?;
    let mut s = SessionSummary::default();
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { continue };
        if !line.contains("\"user_message\"") {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let payload = entry.get("payload");
        if payload.and_then(|p| p.get("type")).and_then(Value::as_str) != Some("user_message") {
            continue;
        }
        if let Some(t) = payload
            .and_then(|p| p.get("message"))
            .and_then(Value::as_str)
            .and_then(clean)
        {
            s.prompts += 1;
            s.last_prompt = Some(t);
        }
    }
    Some(s)
}

/// The thread's name in Codex's index, the latest when it was renamed.
fn codex_thread_name(index: &Path, session_id: &str) -> Option<String> {
    let file = std::fs::File::open(index).ok()?;
    let mut name = None;
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { continue };
        if !line.contains(session_id) {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if entry.get("id").and_then(Value::as_str) == Some(session_id) {
            name = entry
                .get("thread_name")
                .and_then(Value::as_str)
                .and_then(clean)
                .or(name);
        }
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_transcript_gives_title_and_last_typed_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("-work-app");
        std::fs::create_dir(&project).unwrap();
        let path = project.join("abc-1.jsonl");
        let lines = [
            r#"{"type":"user","message":{"role":"user","content":"fix the   login\nbug"}}"#,
            r#"{"type":"ai-title","aiTitle":"Login bug"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"ok"}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"x"}]}}"#,
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"Caveat: meta"}}"#,
            r#"{"type":"user","message":{"role":"user","content":"<command-name>/clear</command-name>"}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"now add a test"}]}}"#,
            r#"{"type":"ai-title","aiTitle":"Login bug and tests"}"#,
            "not json",
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        assert_eq!(
            find_claude_transcript(dir.path(), "abc-1"),
            Some(path.clone())
        );
        assert_eq!(find_claude_transcript(dir.path(), "missing"), None);
        let s = read_claude_transcript(&path).unwrap();
        assert_eq!(s.title.as_deref(), Some("Login bug and tests"));
        assert_eq!(s.last_prompt.as_deref(), Some("now add a test"));
        assert_eq!(s.prompts, 2);
    }

    #[test]
    fn a_title_the_user_set_wins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let lines = [
            r#"{"type":"custom-title","customTitle":"Release prep"}"#,
            r#"{"type":"ai-title","aiTitle":"Something else"}"#,
            r#"{"type":"last-prompt","lastPrompt":"ship it"}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        let s = read_claude_transcript(&path).unwrap();
        assert_eq!(s.title.as_deref(), Some("Release prep"));
        assert_eq!(s.last_prompt.as_deref(), Some("ship it"));
    }

    #[test]
    fn codex_rollout_and_index() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("sessions/2026/12/04");
        std::fs::create_dir_all(&day).unwrap();
        let path = day.join("rollout-2026-12-04T13-02-07-01a2-ff.jsonl");
        let lines = [
            r#"{"type":"session_meta","payload":{"id":"01a2-ff"}}"#,
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"first"}}"#,
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"second one"}}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        assert_eq!(
            find_codex_rollout(&dir.path().join("sessions"), "01a2-ff"),
            Some(path.clone())
        );
        let s = read_codex_rollout(&path).unwrap();
        assert_eq!(s.last_prompt.as_deref(), Some("second one"));
        assert_eq!(s.prompts, 2);
        let index = dir.path().join("session_index.jsonl");
        std::fs::write(
            &index,
            "{\"id\":\"01a2-ff\",\"thread_name\":\"Old\"}\n{\"id\":\"zz\",\"thread_name\":\"Other\"}\n{\"id\":\"01a2-ff\",\"thread_name\":\"Renamed\"}\n",
        )
        .unwrap();
        assert_eq!(
            codex_thread_name(&index, "01a2-ff").as_deref(),
            Some("Renamed")
        );
    }

    #[test]
    fn long_text_is_cut() {
        let long = "a".repeat(MAX_CHARS + 5);
        let c = clean(&long).unwrap();
        assert_eq!(c.chars().count(), MAX_CHARS + 1);
        assert!(c.ends_with('…'));
        assert_eq!(clean("  \n "), None);
    }
}

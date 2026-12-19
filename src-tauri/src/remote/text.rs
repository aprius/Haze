//! What a request looks like on the phone.

use serde_json::Value;

pub fn agent_name(agent: &str) -> &str {
    match agent {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "gemini" => "Gemini CLI",
        "antigravity" => "Antigravity",
        "opencode" => "OpenCode",
        "deepcode" => "Deep Code",
        "commandcode" => "Command Code",
        other => other,
    }
}

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// At most `max` characters, with `…` when cut.
pub fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The last `max` characters, starting on a whole line when it can.
pub fn tail(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let skip = n - max;
    let rest: String = s.chars().skip(skip).collect();
    match rest.find('\n') {
        Some(i) if i + 1 < rest.len() => rest[i + 1..].to_string(),
        _ => rest,
    }
}

fn str_field<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| input.get(*k).and_then(|v| v.as_str()))
        .filter(|s| !s.trim().is_empty())
}

/// The part of a tool call worth reading before allowing it: the command, the
/// file, the address, or else its input as JSON.
pub fn describe_input(tool: &str, input: &Value) -> String {
    if let Some(s) = str_field(input, &["command", "cmd"]) {
        return s.to_string();
    }
    if let Some(cmd) = input.get("command").and_then(|c| c.as_array()) {
        let words: Vec<&str> = cmd.iter().filter_map(|w| w.as_str()).collect();
        if !words.is_empty() {
            return crate::cli::shell_line(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        }
    }
    let file = str_field(input, &["file_path", "path", "notebook_path"]);
    match tool {
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            if let Some(f) = file {
                return f.to_string();
            }
        }
        "WebFetch" => {
            if let Some(u) = str_field(input, &["url"]) {
                return u.to_string();
            }
        }
        "WebSearch" => {
            if let Some(q) = str_field(input, &["query"]) {
                return q.to_string();
            }
        }
        _ => {}
    }
    if let Some(f) = file {
        return f.to_string();
    }
    match input {
        Value::Null => String::new(),
        Value::Object(o) if o.is_empty() => String::new(),
        _ => serde_json::to_string_pretty(input).unwrap_or_default(),
    }
}

/// What a question or plan asks, and the labels of its numbered choices
/// (for `AskUserQuestion`, the first question's options, which its number
/// keys pick).
pub fn describe_question(tool: &str, input: &Value) -> (Option<String>, Vec<String>) {
    match tool {
        "AskUserQuestion" => {
            let questions = input.get("questions").and_then(|q| q.as_array()).cloned().unwrap_or_default();
            let mut text = Vec::new();
            let mut choices = Vec::new();
            for (n, q) in questions.iter().enumerate() {
                let question = q.get("question").and_then(|t| t.as_str()).unwrap_or("").trim();
                if !question.is_empty() {
                    text.push(question.to_string());
                }
                for (i, o) in q.get("options").and_then(|o| o.as_array()).into_iter().flatten().enumerate() {
                    let label = o.get("label").and_then(|l| l.as_str()).unwrap_or("").trim();
                    let desc = o.get("description").and_then(|d| d.as_str()).unwrap_or("").trim();
                    text.push(if desc.is_empty() {
                        format!("  {}. {label}", i + 1)
                    } else {
                        format!("  {}. {label} — {desc}", i + 1)
                    });
                    if n == 0 {
                        choices.push(label.to_string());
                    }
                }
            }
            (Some(text.join("\n")).filter(|t| !t.is_empty()), choices)
        }
        "ExitPlanMode" => {
            let plan = input.get("plan").and_then(|p| p.as_str()).unwrap_or("").trim();
            ((!plan.is_empty()).then(|| format!("Plan:\n{plan}")), Vec::new())
        }
        _ => (None, Vec::new()),
    }
}

/// "Haze · fix login" from the folder and the tab's title.
pub fn place(cwd: Option<&str>, title: Option<&str>) -> String {
    let folder = cwd
        .map(|c| c.trim_end_matches(['/', '\\']))
        .and_then(|c| c.rsplit(['/', '\\']).next())
        .filter(|f| !f.is_empty());
    let title = title.map(str::trim).filter(|t| !t.is_empty() && Some(*t) != folder);
    match (folder, title) {
        (Some(f), Some(t)) => format!("{f} · {}", cut(t, 40)),
        (Some(f), None) => f.to_string(),
        (None, Some(t)) => cut(t, 40),
        (None, None) => String::new(),
    }
}

/// What the terminal shows now: its output played through a terminal
/// emulator of its size, so programs that redraw (Claude Code, Codex) read as
/// on screen rather than as every frame they drew.
pub fn render_screen(output: &[u8], cols: u16, rows: u16) -> String {
    let nz = |n: u16, d: u16| std::num::NonZeroU16::new(n).or(std::num::NonZeroU16::new(d)).expect("non-zero");
    let mut parser = vt100::Parser::new(nz(rows, 40), nz(cols, 120), 0);
    parser.process(output);
    parser.screen().contents()
}

/// The end of a terminal's text, without trailing blank lines.
pub fn screen_tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    let end = all.iter().rposition(|l| !l.trim().is_empty()).map_or(0, |i| i + 1);
    let mut start = end.saturating_sub(lines);
    while start < end && all[start].trim().is_empty() {
        start += 1;
    }
    all[start..end].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn describes_tool_calls() {
        assert_eq!(describe_input("Bash", &json!({"command": "npm test", "description": "x"})), "npm test");
        assert_eq!(describe_input("Edit", &json!({"file_path": "/a/b.rs", "old_string": "x"})), "/a/b.rs");
        assert_eq!(describe_input("WebFetch", &json!({"url": "https://x.dev", "prompt": "p"})), "https://x.dev");
        assert_eq!(describe_input("shell", &json!({"command": ["git", "commit", "-m", "a b"]})), "git commit -m 'a b'");
        assert!(describe_input("mcp__x__y", &json!({"q": 1})).contains("\"q\": 1"));
        assert_eq!(describe_input("X", &json!({})), "");
    }

    #[test]
    fn cuts_and_escapes() {
        assert_eq!(cut("abcdef", 4), "abc…");
        assert_eq!(cut("abc", 4), "abc");
        assert_eq!(escape("<a & b>"), "&lt;a &amp; b&gt;");
        assert_eq!(tail("one\ntwo\nthree", 8), "three");
    }

    #[test]
    fn names_the_place() {
        assert_eq!(place(Some("/w/Haze/"), Some("fix login")), "Haze · fix login");
        assert_eq!(place(Some("/w/Haze"), Some("Haze")), "Haze");
        assert_eq!(place(None, None), "");
    }

    #[test]
    fn renders_what_a_redrawing_program_shows() {
        // A spinner redrawn in place, then a dialog drawn over it.
        let out = "Thinking\u{1b}[1G\u{1b}[2KWorking…\r\n\u{1b}[1A\u{1b}[2K\
                   Which framework?\r\n\u{1b}[2K❯ 1. React\r\n  2. Vue\r\n";
        let screen = render_screen(out.as_bytes(), 40, 6);
        assert_eq!(screen_tail(&screen, 10), "Which framework?\n❯ 1. React\n  2. Vue");
        // The line-by-line reading keeps every frame instead.
        assert!(crate::cli::plain_text(out).contains("Working"));
    }

    #[test]
    fn describes_questions_and_plans() {
        let input = json!({"questions": [
            {"question": "Which framework?", "header": "UI", "multiSelect": false,
             "options": [{"label": "React", "description": "Most used"}, {"label": "Vue", "description": ""}]},
            {"question": "Tests?", "options": [{"label": "Yes"}]}
        ]});
        let (text, choices) = describe_question("AskUserQuestion", &input);
        assert_eq!(text.unwrap(), "Which framework?\n  1. React — Most used\n  2. Vue\nTests?\n  1. Yes");
        assert_eq!(choices, vec!["React", "Vue"]);
        let (plan, choices) = describe_question("ExitPlanMode", &json!({"plan": "1. Do it"}));
        assert_eq!(plan.unwrap(), "Plan:\n1. Do it");
        assert!(choices.is_empty());
        assert_eq!(describe_question("Bash", &json!({})), (None, vec![]));
    }

    #[test]
    fn takes_the_end_of_the_screen() {
        assert_eq!(screen_tail("a\nb\nc\n\n\n", 2), "b\nc");
        assert_eq!(screen_tail("\n\nx\n", 5), "x");
    }
}

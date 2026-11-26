use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};

use crate::agent_hooks::{codex_home, parse_window_obj, AgentLimit};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexQuota {
    account_id: Option<String>,
    limit: Option<AgentLimit>,
    error: Option<&'static str>,
}

pub fn refresh() -> Result<Option<CodexQuota>> {
    let mut command = Command::new("codex");
    // Resolve CODEX_HOME before moving out of the workspace and avoid loading project config.
    let home = std::path::absolute(codex_home()?)?;
    configure(&mut command, &home);
    #[cfg(windows)]
    let child = command.spawn().or_else(|e| {
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(e);
        }
        let mut shim = Command::new("codex.cmd");
        configure(&mut shim, &home);
        shim.spawn()
    });
    #[cfg(not(windows))]
    let child = command.spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => bail!("Could not start Codex to check quota."),
    };
    let result = query(&mut child, Duration::from_secs(20)).map(Some);
    crate::commit_message::kill_tree(&mut child);
    result
}

fn configure(command: &mut Command, home: &std::path::Path) {
    command
        .args([
            "-c",
            "approval_policy=never",
            "-c",
            "features.plugins=false",
            "app-server",
        ])
        .env("CODEX_HOME", home)
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
}

fn query(child: &mut Child, timeout: Duration) -> Result<CodexQuota> {
    let mut input = child.stdin.take().context("Codex input is unavailable.")?;
    let output = child
        .stdout
        .take()
        .context("Codex output is unavailable.")?;
    let (tx, rx) = mpsc::sync_channel(4);
    std::thread::Builder::new()
        .name("codex-quota".into())
        .spawn(move || {
            let mut output = BufReader::new(output.take(1024 * 1024));
            let mut line = Vec::new();
            while output
                .read_until(b'\n', &mut line)
                .is_ok_and(|size| size > 0)
            {
                if let Ok(value) = serde_json::from_slice::<Value>(&line) {
                    if value.get("id").is_some() && tx.send(value).is_err() {
                        break;
                    }
                }
                line.clear();
            }
        })?;
    let deadline = Instant::now() + timeout;
    let mut send = |value: Value| -> Result<()> {
        writeln!(input, "{value}").context("Could not send a quota request to Codex.")
    };
    send(json!({
        "id": 1, "method": "initialize",
        "params": { "clientInfo": { "name": "haze", "version": env!("CARGO_PKG_VERSION") } }
    }))?;
    reply(&rx, 1, deadline)?;
    send(json!({ "method": "initialized" }))?;
    send(json!({ "id": 2, "method": "account/read", "params": { "refreshToken": false } }))?;
    let account = reply(&rx, 2, deadline)?;
    let account_id = account
        .pointer("/account/email")
        .and_then(Value::as_str)
        .filter(|email| !email.is_empty())
        .map(str::to_owned);

    let mut quota = CodexQuota {
        account_id,
        limit: None,
        error: None,
    };
    if account.pointer("/account/type").and_then(Value::as_str) == Some("chatgpt") {
        let reading = send(json!({ "id": 3, "method": "account/rateLimits/read" }))
            .and_then(|()| reply(&rx, 3, deadline));
        match reading {
            Ok(result) => {
                quota.limit =
                    parse_quota(&result, quota.account_id.as_deref(), crate::pty::now_ms());
                if quota.limit.is_none() {
                    quota.error = Some("Codex returned no 5h or 7d quota.");
                }
            }
            Err(_) => quota.error = Some("Could not refresh Codex quota."),
        }
    }
    Ok(quota)
}

fn reply(rx: &Receiver<Value>, id: u64, deadline: Instant) -> Result<Value> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            bail!("Codex quota check timed out.");
        }
        let mut message = match rx.recv_timeout(remaining) {
            Ok(message) => message,
            Err(mpsc::RecvTimeoutError::Timeout) => bail!("Codex quota check timed out."),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                bail!("Codex closed the quota connection.")
            }
        };
        if message["id"].as_u64() == Some(id) {
            if let Some(result) = message.get_mut("result") {
                return Ok(result.take());
            }
            bail!("Codex rejected the quota request.");
        }
    }
}

fn parse_quota(result: &Value, account_id: Option<&str>, now: u64) -> Option<AgentLimit> {
    let limits = result
        .pointer("/rateLimitsByLimitId/codex")
        .filter(|v| v.is_object())
        .unwrap_or(&result["rateLimits"]);
    if limits["limitId"].as_str().is_some_and(|id| id != "codex") {
        return None;
    }
    let window = |minutes| {
        [&limits["primary"], &limits["secondary"]]
            .into_iter()
            .filter(|w| w["windowDurationMins"].as_u64() == Some(minutes))
            .find_map(|w| parse_window_obj(w, now))
    };
    let five_hour = window(300);
    let seven_day = window(10_080);
    if five_hour.is_none() && seven_day.is_none() {
        return None;
    }
    Some(AgentLimit {
        agent: "codex".into(),
        five_hour,
        seven_day,
        updated_at: now,
        source: Some("provider".into()),
        account_id: account_id.map(str::to_owned),
        label: None,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn reads_the_account_and_weekly_quota_without_starting_a_thread() {
        assert_weekly_quota(Some("test@example.com"));
        assert_weekly_quota(None);
    }

    fn assert_weekly_quota(email: Option<&str>) {
        let email_json = json!(email).to_string();
        let mut child = Command::new("sh")
            .args(["-c", r#"
                read -r line
                case "$line" in *'"method":"initialize"'*) ;; *) exit 1 ;; esac
                printf '%s\n' '{"id":1,"result":{}}'
                read -r line
                case "$line" in *'"method":"initialized"'*) ;; *) exit 1 ;; esac
                read -r line
                case "$line" in *'"method":"account/read"'*) ;; *) exit 1 ;; esac
                printf '{"id":2,"result":{"account":{"type":"chatgpt","email":%s}}}\n' "$1"
                read -r line
                case "$line" in *'"method":"account/rateLimits/read"'*) ;; *) exit 1 ;; esac
                printf '%s\n' '{"method":"unrelated/event","params":{}}'
                printf '%s\n' '{"id":3,"result":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":42,"windowDurationMins":10080,"resetsAt":1800000000}}}}'
            "#, "quota-test", &email_json])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let result = query(&mut child, Duration::from_secs(2));
        let status = child.wait().unwrap();
        let quota = result.unwrap();
        assert!(status.success());
        assert_eq!(quota.account_id.as_deref(), email);
        assert!(quota.error.is_none());
        let limit = quota.limit.unwrap();
        assert_eq!(limit.account_id.as_deref(), email);
        assert!(limit.five_hour.is_none());
        assert_eq!(limit.seven_day.unwrap().resets_at, Some(1_800_000_000_000));
    }
}

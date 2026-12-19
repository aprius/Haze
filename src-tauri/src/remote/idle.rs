//! How long since the last keyboard or mouse input, to tell whether you are
//! at the computer. `None` where the system does not say (Linux without
//! `xprintidle`): then only "away" said by you counts.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long since the last keyboard or mouse input. Asked often (each check
/// of whether you are away, each look from the phone), and on macOS and
/// Linux it runs a program: a fresh answer is reused for a moment.
pub fn idle() -> Option<Duration> {
    static LAST: Mutex<Option<(Instant, Option<Duration>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, idle)) = *last {
        if at.elapsed() < Duration::from_millis(500) {
            return idle.map(|d| d + at.elapsed());
        }
    }
    let idle = measure();
    *last = Some((Instant::now(), idle));
    idle
}

#[cfg(target_os = "macos")]
fn measure() -> Option<Duration> {
    // IOHIDSystem's HIDIdleTime, in nanoseconds.
    let out = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-c", "IOHIDSystem", "-d", "4", "-r", "-k", "HIDIdleTime"])
        .output()
        .ok()?;
    parse_ioreg(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(any(target_os = "macos", test))]
fn parse_ioreg(text: &str) -> Option<Duration> {
    let line = text.lines().find(|l| l.contains("\"HIDIdleTime\""))?;
    let ns: u64 = line.rsplit('=').next()?.trim().parse().ok()?;
    Some(Duration::from_nanos(ns))
}

#[cfg(windows)]
fn measure() -> Option<Duration> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` is a valid LASTINPUTINFO with its size set.
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return None;
    }
    let now = unsafe { GetTickCount() };
    Some(Duration::from_millis(u64::from(now.wrapping_sub(info.dwTime))))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn measure() -> Option<Duration> {
    let out = std::process::Command::new("xprintidle").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let ms: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    Some(Duration::from_millis(ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_hid_idle_time() {
        let text = "+-o IOHIDSystem  <class IOHIDSystem>\n    {\n      \"HIDIdleTime\" = 3042000000\n    }\n";
        assert_eq!(parse_ioreg(text), Some(Duration::from_millis(3042)));
        assert_eq!(parse_ioreg("nothing"), None);
    }
}

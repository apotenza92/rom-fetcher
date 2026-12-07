//! How long the user has not used the keyboard or the mouse. An update
//! that waits for the user can go ahead when the computer is idle, also
//! when the ROMFetcher window is in front.

use std::time::Duration;

/// The time since the last keyboard or mouse input in this session, or
/// `None` when the system does not tell.
pub fn idle_time() -> Option<Duration> {
    imp::idle_time()
}

#[cfg(target_os = "windows")]
mod imp {
    use std::time::Duration;

    #[repr(C)]
    struct LastInputInfo {
        cb_size: u32,
        time: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetTickCount() -> u32;
    }

    pub fn idle_time() -> Option<Duration> {
        let mut info = LastInputInfo {
            cb_size: std::mem::size_of::<LastInputInfo>() as u32,
            time: 0,
        };
        // SAFETY: `info` is a valid LASTINPUTINFO with its size set.
        if unsafe { GetLastInputInfo(&mut info) } == 0 {
            return None;
        }
        // SAFETY: GetTickCount has no arguments and cannot fail.
        let now = unsafe { GetTickCount() };
        // Both counters wrap after 49.7 days: the difference is correct.
        Some(Duration::from_millis(now.wrapping_sub(info.time) as u64))
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::time::Duration;

    /// kCGEventSourceStateCombinedSessionState
    const COMBINED_SESSION_STATE: i32 = 0;
    /// kCGAnyInputEventType
    const ANY_INPUT_EVENT: u32 = u32::MAX;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    }

    pub fn idle_time() -> Option<Duration> {
        // SAFETY: the function takes two plain values and returns seconds.
        let seconds = unsafe {
            CGEventSourceSecondsSinceLastEventType(COMBINED_SESSION_STATE, ANY_INPUT_EVENT)
        };
        (seconds.is_finite() && seconds >= 0.0).then(|| Duration::from_secs_f64(seconds))
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod imp {
    use std::process::{Command, Stdio};
    use std::time::Duration;

    /// GNOME tells the idle time on D-Bus. Other desktops on X11 can have
    /// `xprintidle`. Both give milliseconds.
    pub fn idle_time() -> Option<Duration> {
        gnome().or_else(xprintidle).map(Duration::from_millis)
    }

    fn output(program: &str, args: &[&str]) -> Option<String> {
        let out = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn gnome() -> Option<u64> {
        // The output is "(uint64 12345,)".
        let text = output(
            "gdbus",
            &[
                "call",
                "--session",
                "--dest",
                "org.gnome.Mutter.IdleMonitor",
                "--object-path",
                "/org/gnome/Mutter/IdleMonitor/Core",
                "--method",
                "org.gnome.Mutter.IdleMonitor.GetIdletime",
            ],
        )?;
        let digits: String = text
            .split_whitespace()
            .nth(1)?
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().ok()
    }

    fn xprintidle() -> Option<u64> {
        output("xprintidle", &[])?.trim().parse().ok()
    }
}

#[cfg(test)]
mod tests {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    #[test]
    fn idle_time_is_known() {
        let idle = super::idle_time().expect("the system tells the idle time");
        // Less than the age of the universe: the value is not garbage.
        assert!(idle.as_secs() < 400 * 24 * 60 * 60);
    }
}

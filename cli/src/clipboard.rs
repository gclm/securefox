//! Clipboard helpers.
//!
//! Shelling out to the platform tool keeps the CLI free of a native GUI dependency
//! and behaves identically in terminals, tmux and CI.

use std::io::Write;
use std::process::{Command, Stdio};

/// Copy `text` to the system clipboard. Returns `false` when no tool is available.
pub fn copy(text: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        pipe_into("pbcopy", &[], text)
    }

    #[cfg(target_os = "linux")]
    {
        pipe_into("wl-copy", &[], text)
            || pipe_into("xclip", &["-selection", "clipboard"], text)
            || pipe_into("xsel", &["--clipboard", "--input"], text)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (text, pipe_into as fn(&str, &[&str], &str) -> bool);
        false
    }
}

fn pipe_into(program: &str, args: &[&str], text: &str) -> bool {
    let mut child = match Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };

    if let Some(stdin) = child.stdin.as_mut() {
        if stdin.write_all(text.as_bytes()).is_err() {
            let _ = child.kill();
            return false;
        }
    }

    matches!(child.wait(), Ok(status) if status.success())
}

/// Copy now and schedule a best-effort wipe after `seconds`.
///
/// The wipe runs in a detached thread so the command can exit immediately.
pub fn copy_with_wipe(text: &str, seconds: u64) -> bool {
    if !copy(text) {
        return false;
    }

    let owned = text.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        // Only clear if our value is still there is not observable; clearing is safer
        // than leaving a password on the clipboard indefinitely.
        if copy_is_still(&owned) {
            copy("");
        }
    });

    true
}

/// Best-effort check that the clipboard still holds our value.
fn copy_is_still(expected: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        match Command::new("pbpaste").output() {
            Ok(output) => String::from_utf8_lossy(&output.stdout) == expected,
            Err(_) => false,
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = expected;
        false
    }
}

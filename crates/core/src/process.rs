//! Child processes (`pg_dump`, `psql`, `pg_restore`).

use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use crate::cancel::Cancel;
use crate::error::{Error, Result};

/// Characters of stderr kept for errors and the log.
pub const STDERR_TAIL_CHARS: usize = 4000;
const STDERR_KEEP_BYTES: usize = 64 * 1024;
const POLL: Duration = Duration::from_millis(100);

/// Keeps a console window from flashing up for each child on Windows.
pub fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Runs `cmd` to completion. `tick` is called about every 100 ms while it
/// runs (for progress). On cancellation the child is killed and
/// `Err(Cancelled)` returned. Returns the stderr tail on success; a non-zero
/// exit gives `ToolFailed` with that tail.
pub fn run_tool(
    mut cmd: Command,
    tool: &'static str,
    cancel: &Cancel,
    mut tick: impl FnMut(),
) -> Result<String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    hide_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::io(format!("cannot start {tool}"), e))?;
    let mut stderr = child.stderr.take().expect("stderr piped");
    let reader = thread::spawn(move || {
        let mut kept: Vec<u8> = Vec::new();
        let mut buf = [0u8; 8192];
        while let Ok(n) = stderr.read(&mut buf) {
            if n == 0 {
                break;
            }
            kept.extend_from_slice(&buf[..n]);
            if kept.len() > 2 * STDERR_KEEP_BYTES {
                kept.drain(..kept.len() - STDERR_KEEP_BYTES);
            }
        }
        kept
    });

    let status = loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            // Not joined: a grandchild could keep stderr open.
            drop(reader);
            return Err(Error::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                tick();
                thread::sleep(POLL);
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::io(format!("waiting for {tool}"), e));
            }
        }
    };
    let kept = reader.join().unwrap_or_default();
    let text = String::from_utf8_lossy(&kept);
    let tail = crate::log::tail_chars(&text, STDERR_TAIL_CHARS).to_string();
    if status.success() {
        Ok(tail)
    } else {
        Err(Error::ToolFailed {
            tool,
            code: status.code(),
            stderr_tail: tail,
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn success_failure_and_cancel() {
        let mut ok = Command::new("sh");
        ok.args(["-c", "echo warn >&2"]);
        assert_eq!(
            run_tool(ok, "sh", &Cancel::new(), || {}).unwrap().trim(),
            "warn"
        );

        let mut bad = Command::new("sh");
        bad.args(["-c", "echo boom >&2; exit 3"]);
        match run_tool(bad, "sh", &Cancel::new(), || {}) {
            Err(Error::ToolFailed {
                code, stderr_tail, ..
            }) => {
                assert_eq!(code, Some(3));
                assert_eq!(stderr_tail.trim(), "boom");
            }
            other => panic!("{other:?}"),
        }

        let cancel = Cancel::new();
        let mut slow = Command::new("sh");
        slow.args(["-c", "exec sleep 30"]);
        let mut ticks = 0;
        let c2 = cancel.clone();
        let r = run_tool(slow, "sh", &cancel, || {
            ticks += 1;
            if ticks == 2 {
                c2.cancel();
            }
        });
        assert!(matches!(r, Err(Error::Cancelled)));
    }
}

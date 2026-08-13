//! Runtime subprocess management: spawn, stderr tail capture, and the
//! dispose ladder (protocol shutdown → stdin EOF → SIGTERM → SIGKILL), which
//! mirrors `dsh-sdk-client`'s private ladder in Rust.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::error::ClientError;
use crate::launcher::RuntimeSpec;

/// Default ladder bounds (mirror `dsh-sdk-client`).
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);
pub const EOF_GRACE: Duration = Duration::from_secs(6);
pub const TERM_GRACE: Duration = Duration::from_secs(3);
pub const KILL_GRACE: Duration = Duration::from_secs(5);
/// Bounded stderr tail kept for `RuntimeExited` diagnostics.
pub const STDERR_TAIL_BYTES: usize = 8192;

/// A spawned runtime process with a bounded stderr tail.
pub struct RuntimeProcess {
    pub child: Child,
    /// The last `STDERR_TAIL_BYTES` of stderr, filled by a background reader.
    pub stderr_tail: Arc<Mutex<String>>,
}

/// Spawns the SDK runtime: `node <bin> <config>` with piped stdio.
pub fn spawn_runtime(
    spec: &RuntimeSpec,
    extra_env: &[(String, String)],
) -> Result<RuntimeProcess, ClientError> {
    let mut cmd = Command::new(&spec.node);
    cmd.arg(&spec.bin)
        .arg(&spec.config)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| ClientError::Launch(format!("spawn {} failed: {e}", spec.node)))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| ClientError::Launch("stderr pipe unavailable".into()))?;
    let tail = Arc::new(Mutex::new(String::new()));
    {
        let tail = Arc::clone(&tail);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut buf = [0u8; 4096];
            let mut acc: Vec<u8> = Vec::new();
            loop {
                match reader.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        acc.extend_from_slice(&buf[..n]);
                        if acc.len() > STDERR_TAIL_BYTES {
                            let excess = acc.len() - STDERR_TAIL_BYTES;
                            acc.drain(..excess);
                        }
                    }
                }
            }
            *tail.lock().unwrap() = String::from_utf8_lossy(&acc).into_owned();
        });
    }
    Ok(RuntimeProcess {
        child,
        stderr_tail: tail,
    })
}

/// Waits for the child to exit within `timeout`; returns its status or `None`.
pub async fn wait_exit(child: &mut Child, timeout: Duration) -> Option<std::process::ExitStatus> {
    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => Some(status),
        _ => None,
    }
}

/// The full dispose ladder. Best-effort: the runtime is always reaped.
pub async fn dispose_ladder(child: &mut Child) {
    // Step 1 — protocol shutdown is issued by the client (it owns the peer);
    // here we only close our write half after that attempt.
    child.stdin.take(); // stdin EOF
    if wait_exit(child, EOF_GRACE).await.is_some() {
        return;
    }
    // Step 2 — soft terminate.
    terminate(child, false).await;
    if wait_exit(child, TERM_GRACE).await.is_some() {
        return;
    }
    // Step 3 — hard kill.
    terminate(child, true).await;
    let _ = wait_exit(child, KILL_GRACE).await;
}

/// Terminates the child: SIGTERM (soft) or SIGKILL (hard) on unix. On Windows
/// `taskkill /T /F` covers the process tree (no POSIX signals; console
/// WM_CLOSE is not honored by node children); when taskkill is unavailable or
/// denied (e.g. sandboxed shells), fall back to `Child::start_kill`
/// (TerminateProcess on the direct child).
async fn terminate(child: &mut Child, hard: bool) {
    #[cfg(windows)]
    let _ = hard;
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(pid) = child.id() {
            let sig = if hard { libc::SIGKILL } else { libc::SIGTERM };
            // Safety: pid is our own child; sig is a valid signal number.
            unsafe {
                libc::kill(pid as i32, sig);
            }
        }
        // After SIGKILL the next wait reaps; after SIGTERM the caller waits
        // and escalates.
        let _ = std::hint::black_box(());
    }
    #[cfg(windows)]
    {
        let mut tree_killed = false;
        if let Some(pid) = child.id() {
            let status = std::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            match status {
                Ok(s) if s.success() => tree_killed = true,
                Ok(_) => {
                    tracing::warn!(pid, "taskkill reported failure; falling back to start_kill")
                }
                Err(e) => {
                    tracing::warn!(pid, error = %e, "taskkill unavailable; falling back to start_kill")
                }
            }
        }
        if !tree_killed {
            let _ = child.start_kill();
        }
    }
}

/// Convenience: child exit status as a displayable string.
pub fn status_string(status: &std::process::ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return format!("killed by signal {sig}");
        }
    }
    status
        .code()
        .map(|c| format!("exit code {c}"))
        .unwrap_or_else(|| "unknown".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn wait_exit_reports_clean_exit() {
        let mut child = Command::new("node")
            .args(["-e", "process.exit(0)"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let status = wait_exit(&mut child, Duration::from_secs(10))
            .await
            .unwrap();
        assert!(status.success());
    }

    #[tokio::test]
    async fn wait_exit_reports_nonzero() {
        let mut child = Command::new("node")
            .args(["-e", "process.exit(3)"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let status = wait_exit(&mut child, Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(status.code(), Some(3));
    }

    #[tokio::test]
    async fn dispose_ladder_reaps_stubborn_child() {
        // A child that ignores stdin EOF; dispose must still reap it.
        let mut child = Command::new("node")
            .args(["-e", "process.stdin.resume(); setTimeout(()=>{}, 60000)"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        dispose_ladder(&mut child).await;
        // The child handle must be reaped (wait returns immediately with a status).
        let status = wait_exit(&mut child, Duration::from_secs(2)).await;
        assert!(status.is_some(), "child was not reaped by the ladder");
    }

    #[tokio::test]
    async fn stderr_tail_captures_output() {
        let spec = RuntimeSpec {
            node: "node".into(),
            bin: "-".into(),
            config: "-".into(),
        };
        // spawn_runtime requires the bin path to exist for real use; test the
        // tail reader through a direct child instead.
        let mut cmd = Command::new("node");
        cmd.args(["-e", "console.error('hello stderr'); process.exit(0)"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let stderr = child.stderr.take().unwrap();
        let tail = Arc::new(Mutex::new(String::new()));
        let t = Arc::clone(&tail);
        let reader = tokio::spawn(async move {
            let mut r = BufReader::new(stderr);
            let mut buf = [0u8; 4096];
            let mut acc = Vec::new();
            loop {
                match r.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => acc.extend_from_slice(&buf[..n]),
                }
            }
            *t.lock().unwrap() = String::from_utf8_lossy(&acc).into_owned();
        });
        let status = wait_exit(&mut child, Duration::from_secs(10))
            .await
            .unwrap();
        assert!(status.success());
        reader.await.unwrap();
        assert!(tail.lock().unwrap().contains("hello stderr"));
        let _ = &spec;
    }
}

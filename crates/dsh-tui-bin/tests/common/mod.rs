//! Shared helpers for dsh-tui-bin integration tests: harness discovery,
//! mock-LLM spawning, and per-run session roots.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

/// Mock server behavior script and fixed content, if any.
#[derive(Debug, Clone)]
pub struct MockSpec {
    pub sequence: String,
    pub success_text: Option<String>,
    pub reasoning_text: Option<String>,
    /// Tool name emitted by `tool_call_success`.
    pub tool_name: Option<String>,
    /// Raw JSON arguments emitted by `tool_call_success`.
    pub tool_arguments: Option<String>,
    /// Inter-chunk delay for `slow_success`, in milliseconds.
    pub chunk_delay_ms: Option<u64>,
}

impl Default for MockSpec {
    fn default() -> Self {
        MockSpec {
            sequence: "success".into(),
            success_text: None,
            reasoning_text: None,
            tool_name: None,
            tool_arguments: None,
            chunk_delay_ms: None,
        }
    }
}

/// Locates the harness checkout: `DSH_HARNESS` env or the default wrapper layout.
pub fn harness_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DSH_HARNESS") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    // crates/dsh-tui-bin/tests -> ../.. = wrapper root
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("vender/deepseek-harness")
}

/// The SDK runtime bin in a built harness.
pub fn runtime_bin(harness: &Path) -> PathBuf {
    harness.join("packages/examples/jsonrpc-demo/lib/bin.js")
}

/// Whether the harness runtime is built (integration tests skip otherwise).
pub fn harness_built(harness: &Path) -> bool {
    runtime_bin(harness).is_file()
}

/// Ensures the config-dir module anchor exists so bare plugin names in
/// `configs/tui.cordis.yml` resolve: runs the wrapper linker (idempotent)
/// when a link is missing. Not every test binary composes tui.cordis.yml.
#[allow(dead_code)]
pub fn ensure_dsh_plugin_links() {
    let wrapper = wrapper_root();
    let anchor =
        wrapper.join("configs/node_modules/@deepseek-ai/dsh-sdk-jsonrpc-server/package.json");
    if anchor.is_file() {
        return;
    }
    let status = std::process::Command::new("node")
        .arg("scripts/link-dsh-plugins.mjs")
        .current_dir(&wrapper)
        .status()
        .expect("spawn plugin linker");
    assert!(status.success(), "plugin linker failed");
}

/// Spawns the llm-mock-server via the wrapper launcher (built library, no
/// child processes) and waits for its `ready` record; returns the child and
/// the advertised `/v1` base URL.
pub async fn spawn_mock_llm(spec: &MockSpec) -> (tokio::process::Child, String) {
    // crates/dsh-tui-bin/tests -> ../.. = wrapper root
    let wrapper = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut args = vec![
        "scripts/mock-llm-launcher.mjs".to_string(),
        "--port".to_string(),
        "0".to_string(), // OS-assigned; the ready record reports the actual port
        "--api-key".to_string(),
        "mock-key".to_string(),
        "--sequence".to_string(),
        spec.sequence.clone(),
        "--repeat-last".to_string(),
    ];
    if let Some(text) = &spec.success_text {
        args.extend(["--success-text".to_string(), text.clone()]);
    }
    if let Some(text) = &spec.reasoning_text {
        args.extend(["--reasoning-text".to_string(), text.clone()]);
    }
    if let Some(name) = &spec.tool_name {
        args.extend(["--tool-name".to_string(), name.clone()]);
    }
    if let Some(raw) = &spec.tool_arguments {
        args.extend(["--tool-arguments".to_string(), raw.clone()]);
    }
    if let Some(ms) = spec.chunk_delay_ms {
        args.extend(["--chunk-delay-ms".to_string(), ms.to_string()]);
    }
    let mut child = Command::new("node")
        .args(&args)
        .current_dir(&wrapper)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn mock llm launcher");

    let stdout = child.stdout.take().expect("mock stdout pipe");
    let mut lines = BufReader::new(stdout).lines();
    let ready = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let line = lines.next_line().await.expect("mock stdout read");
            let line = line.expect("mock stdout ended before ready record");
            if line.contains("ready") {
                let record: serde_json::Value = serde_json::from_str(&line)
                    .unwrap_or_else(|_| panic!("malformed ready record: {line}"));
                let base_url = record["baseURL"].as_str().expect("ready record baseURL");
                return base_url.to_string();
            }
        }
    })
    .await;
    if ready.is_err() {
        let _ = child.kill().await;
        panic!("mock llm server did not report ready within 30s");
    }
    let base_url = ready.expect("ready record");
    (child, base_url)
}

/// Unique temporary session root per test run.
pub fn temp_session_root() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("dsh-tui-m1-{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Environment additions for the runtime pointing it at the mock server.
pub fn mock_env(base_url: &str, session_root: &Path) -> Vec<(String, String)> {
    vec![
        ("DEEPSEEK_BASE_URL".into(), base_url.to_string()),
        ("DEEPSEEK_API_KEY".into(), "mock-key".into()),
        (
            "DSH_SESSION_ROOT".into(),
            session_root.to_string_lossy().into_owned(),
        ),
    ]
}

/// The wrapper root: crates/dsh-tui-bin/tests -> ../..
/// Shared across test binaries; not every binary uses every helper.
#[allow(dead_code)]
pub fn wrapper_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Where the wrapper bridge publishes its loopback port at startup (before
/// any session exists to broadcast on).
#[allow(dead_code)]
pub fn bridge_port_file() -> PathBuf {
    wrapper_root().join("configs/.bridge-port")
}

/// One held bridge-port lock; the lock file is removed on drop.
#[allow(dead_code)]
pub struct BridgeLock(PathBuf);

impl Drop for BridgeLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Serializes runtime-spawning tests: every spawned bridge publishes its
/// port to the same `configs/.bridge-port` path, so concurrent tests (cargo
/// runs test binaries and test fns in parallel) would read each other's
/// ports. Locks are file-based because the tests span processes. A lock
/// older than `BRIDGE_LOCK_STALE` was left by a killed process and is
/// stolen; otherwise waits up to `timeout` for the current holder.
#[allow(dead_code)]
pub async fn acquire_bridge_lock(timeout: Duration) -> BridgeLock {
    const BRIDGE_LOCK_STALE: Duration = Duration::from_secs(300);
    let path = bridge_port_file().with_extension("port.lock");
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => return BridgeLock(path),
            Err(_) => {
                let stale = std::fs::metadata(&path)
                    .and_then(|meta| meta.modified())
                    .ok()
                    .and_then(|modified| modified.elapsed().ok())
                    .is_some_and(|age| age > BRIDGE_LOCK_STALE);
                if stale {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "bridge lock not released within {timeout:?}"
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Polls the bridge port file until the bridge announces its loopback port.
#[allow(dead_code)]
pub async fn wait_for_bridge_port(timeout: Duration) -> u16 {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Ok(text) = std::fs::read_to_string(bridge_port_file()) {
            if let Ok(port) = text.trim().parse::<u16>() {
                return port;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "bridge port file never appeared"
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

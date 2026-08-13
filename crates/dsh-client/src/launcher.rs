//! Runtime discovery: locate the harness build and its SDK runtime entry.
//!
//! Discovery order: explicit `--runtime-dir` argument → `DSH_RUNTIME_DIR`
//! environment variable → default `vender/deepseek-harness` relative to the
//! current directory (the wrapper repo layout). The `PATH`-based `dsh` step
//! of the plan is deferred: `dsh` on PATH is the profile launcher, whose
//! installation layout does not expose the SDK runtime bin.

use std::path::{Path, PathBuf};

use crate::error::ClientError;

/// Everything needed to spawn one SDK runtime subprocess.
#[derive(Debug, Clone)]
pub struct RuntimeSpec {
    /// The node executable (from PATH; engines ^22.19 || >=24).
    pub node: String,
    /// `packages/examples/jsonrpc-demo/lib/bin.js` in the harness build.
    pub bin: PathBuf,
    /// The cordis.yml composition (defaults to `examples/jsonrpc-agent/cordis.yml`).
    pub config: PathBuf,
}

impl RuntimeSpec {
    /// Overrides the composition config.
    pub fn with_config(mut self, config: PathBuf) -> Self {
        self.config = config;
        self
    }
}

/// The default harness location when neither argument nor env is given.
pub const DEFAULT_HARNESS_DIR: &str = "vender/deepseek-harness";

/// Locates the harness build and returns the SDK runtime launch spec.
pub fn discover_runtime(explicit: Option<&Path>) -> Result<RuntimeSpec, ClientError> {
    let dir = match explicit {
        Some(d) => d.to_path_buf(),
        None => match std::env::var_os("DSH_RUNTIME_DIR") {
            Some(d) => PathBuf::from(d),
            None => PathBuf::from(DEFAULT_HARNESS_DIR),
        },
    };
    let bin = dir.join("packages/examples/jsonrpc-demo/lib/bin.js");
    if !bin.is_file() {
        return Err(ClientError::Launch(format!(
            "runtime bin not found at {} — build the harness first (cd vender/deepseek-harness && pnpm install && pnpm run build:lib), or point DSH_RUNTIME_DIR at a built checkout",
            bin.display()
        )));
    }
    let config = dir.join("examples/jsonrpc-agent/cordis.yml");
    if !config.is_file() {
        return Err(ClientError::Launch(format!(
            "runtime composition not found at {}",
            config.display()
        )));
    }
    Ok(RuntimeSpec {
        node: "node".to_string(),
        bin,
        config,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_dir_reports_readable_error() {
        let err = discover_runtime(Some(Path::new("definitely/not/here"))).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("runtime bin not found"), "{msg}");
    }
}

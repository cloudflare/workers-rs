//! Build Output for projects configured with `cloudflare.config.ts`, the
//! config of the `cf` CLI.
//!
//! When the crate root has a `cloudflare.config.ts`, worker-build writes the
//! Worker it built into `.cloudflare/output/v1` as well, which
//! `cf deploy --prebuilt` deploys. The config is loaded with the cf the
//! project installs, through node, so a cf project needs node and
//! `npm install --save-dev cf`.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{bail, Context, Result};

/// The config file cf reads from the directory it runs in.
pub const CONFIG_FILE: &str = "cloudflare.config.ts";

const HELPER: &str = include_str!("./js/cf.mjs");

/// The config of a cf project at `crate_path`, if it is one.
pub fn config(crate_path: &Path) -> Option<PathBuf> {
    let path = crate_path.join(CONFIG_FILE);
    path.is_file().then_some(path)
}

/// Writes `.cloudflare/output` in `crate_path` for the Worker built into
/// `bundle_dir`, with the config evaluated in `mode` (`cf dev --mode`,
/// `cf deploy --mode`).
pub fn write_build_output(
    crate_path: &Path,
    bundle_dir: &Path,
    mode: Option<&str>,
    version: &str,
) -> Result<()> {
    let helper_dir = crate_path.join(".cloudflare").join("worker-build");
    fs::create_dir_all(&helper_dir)
        .with_context(|| format!("Failed to create {}", helper_dir.display()))?;
    let helper = helper_dir.join("cf.mjs");
    if fs::read_to_string(&helper).ok().as_deref() != Some(HELPER) {
        fs::write(&helper, HELPER)
            .with_context(|| format!("Failed to write {}", helper.display()))?;
    }

    let node = which::which("node").context(
        "cloudflare.config.ts needs node to load it, and no node is on PATH: install node (cf needs ^22.23.0, ^24.22.0 or ^26.12.0)",
    )?;
    let mut cmd = Command::new(node);
    cmd.arg(&helper)
        .arg(crate_path)
        .arg(bundle_dir)
        .arg(version);
    if let Some(mode) = mode {
        cmd.arg(mode);
    }
    let status = cmd
        .status()
        .context("Failed to run node to write the Build Output")?;
    if !status.success() {
        bail!("Failed to write the Build Output for {CONFIG_FILE} ({status})");
    }
    Ok(())
}

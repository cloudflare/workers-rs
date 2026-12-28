//! `#[worker::pre_init]`: functions the module exports, and lists in the
//! `__wasm_bindgen_pre_init` section, to run before its first event.
//! wasm-bindgen makes them the first step of the module's start sequence and,
//! when Node is around, runs them at build time and keeps the memory they
//! leave (`--experimental-pre-init-snapshot`).

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{bail, Context, Result};
use wasmparser::{Parser, Payload};

use crate::build::PBAR;
use crate::versions::MIN_PRE_INIT_WASM_BINDGEN_VERSION;

/// The export a `#[worker::pre_init]` function gives the module.
pub const PRE_INIT_EXPORT: &str = "__worker_pre_init_fn";
/// The prefix of the export each `#[worker::pre_init]` static gives it.
pub const PRE_INIT_STATIC_PREFIX: &str = "__worker_pre_init$";

/// How `WORKER_BUILD_PRE_INIT` asks for the snapshot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// Run the function at instantiation.
    Off,
    /// Take the snapshot when Node is found, warn otherwise.
    Auto,
    /// Fail the build when the snapshot can't be taken.
    Required,
}

fn mode() -> Mode {
    match env::var("WORKER_BUILD_PRE_INIT").as_deref() {
        Ok("0") | Ok("false") => Mode::Off,
        Ok("1") | Ok("true") => Mode::Required,
        _ => Mode::Auto,
    }
}

/// The pre-init exports of the module cargo built at `wasm`, in the order
/// wasm-bindgen runs them: the statics' (sorted), then the function's. Each
/// static's initializer builds the statics it needs itself, so their order
/// doesn't matter, and the function can read any of them.
pub fn pre_init_exports(wasm: &Path) -> Result<Vec<String>> {
    let bytes = fs::read(wasm).with_context(|| format!("Failed to read {}", wasm.display()))?;
    let mut statics = Vec::new();
    let mut function = None;
    for payload in Parser::new(0).parse_all(&bytes) {
        if let Payload::ExportSection(reader) = payload? {
            for export in reader {
                let name = export?.name;
                if name == PRE_INIT_EXPORT {
                    function = Some(name.to_string());
                } else if name.starts_with(PRE_INIT_STATIC_PREFIX) {
                    statics.push(name.to_string());
                }
            }
        }
    }
    statics.sort();
    statics.extend(function);
    Ok(statics)
}

/// `message` with the pre-init exports it names written as the Rust items
/// they come from.
pub fn describe_exports(message: &str) -> String {
    let message = message.replace(PRE_INIT_EXPORT, "the #[pre_init] fn");
    message.replace(PRE_INIT_STATIC_PREFIX, "the #[pre_init] static ")
}

/// The wasm-bindgen arguments for the module at `wasm`: none without a
/// pre-init function. wasm-bindgen finds the functions in the section the
/// macro writes; worker-build only says whether to take the snapshot.
pub fn bindgen_args(wasm: &Path, version: &str, bindgen_override: bool) -> Result<Vec<String>> {
    let exports = pre_init_exports(wasm)?;
    if exports.is_empty() {
        return Ok(Vec::new());
    }
    if !bindgen_override && semver::Version::parse(version)? < *MIN_PRE_INIT_WASM_BINDGEN_VERSION {
        bail!(
            "#[worker::pre_init] needs wasm-bindgen {} or later, but this crate uses {version}. \
             Update its wasm-bindgen dependency, or set WASM_BINDGEN_BIN to a newer wasm-bindgen \
             CLI.",
            *MIN_PRE_INIT_WASM_BINDGEN_VERSION
        );
    }
    Ok(if take_snapshot() {
        vec!["--experimental-pre-init-snapshot".to_string()]
    } else {
        Vec::new()
    })
}

/// The Node that takes the snapshot: `NODE_BIN`, or `node` on `PATH`.
pub fn node() -> PathBuf {
    env::var_os("NODE_BIN").map_or_else(|| "node".into(), PathBuf::from)
}

/// Whether an Emscripten build links with `WASM_BINDGEN_PRE_INIT_SNAPSHOT`,
/// so that the glue of a module with pre-init functions can hand
/// [`crate::emscripten_pre_init`] the snapshot. The glue of a module without
/// them doesn't change.
pub fn emscripten_snapshot_glue() -> bool {
    mode() != Mode::Off
}

/// [`take_snapshot`] for an Emscripten build, where Node is required unless
/// `WORKER_BUILD_PRE_INIT=0` says otherwise. Rust's `HashMap`s seed themselves
/// with random numbers there, which a Worker can't draw outside a handler, so
/// most pre-init functions can only run at build time.
pub fn take_emscripten_snapshot() -> Result<bool> {
    match mode() {
        Mode::Off => {
            PBAR.info(
                "WORKER_BUILD_PRE_INIT=0: #[worker::pre_init] runs at instantiation, where \
                 Emscripten builds can't draw random numbers (a HashMap does)",
            );
            Ok(false)
        }
        Mode::Required => Ok(true),
        Mode::Auto => {
            if which::which(node()).is_err() {
                bail!(
                    "#[worker::pre_init] in an --emscripten build needs Node 22.15 or later to \
                     run at build time, and node was not found (set NODE_BIN or put node on \
                     PATH). It can't run when the Worker starts instead: Rust's HashMap draws \
                     random numbers, which a Worker can't outside a handler. \
                     WORKER_BUILD_PRE_INIT=0 builds without the snapshot anyway; the \
                     functions then run when the module is instantiated, and abort it if they \
                     draw random numbers."
                );
            }
            Ok(true)
        }
    }
}

/// Whether to take the snapshot, from `WORKER_BUILD_PRE_INIT` and whether
/// Node is around. Says why when it won't: the functions then run at
/// instantiation.
pub fn take_snapshot() -> bool {
    match mode() {
        Mode::Off => {
            PBAR.info("WORKER_BUILD_PRE_INIT=0: #[worker::pre_init] runs at instantiation");
            false
        }
        Mode::Required => true,
        Mode::Auto => {
            if which::which(node()).is_err() {
                PBAR.warn(
                    "node was not found (set NODE_BIN or put node on PATH): \
                     #[worker::pre_init] runs at instantiation",
                );
                false
            } else {
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_exports_names_the_rust_items() {
        assert_eq!(
            describe_exports("pre-init: __worker_pre_init_fn called JavaScript"),
            "pre-init: the #[pre_init] fn called JavaScript"
        );
        assert_eq!(
            describe_exports("pre-init: __worker_pre_init$app::config::CONFIG called JavaScript"),
            "pre-init: the #[pre_init] static app::config::CONFIG called JavaScript"
        );
    }
}

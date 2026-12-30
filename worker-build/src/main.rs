use std::{
    env,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result};
use clap::Parser;

pub(crate) mod binary;
mod build;
mod build_lock;
mod emoji;
mod emscripten;
mod lockfile;
mod producers;
mod source_map;
mod versions;
mod wasm_util;

use build::{Build, BuildOptions};
use build_lock::BuildLock;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn update_package_json(out_dir: &Path) -> Result<()> {
    let package_json_path = output_path(out_dir, "package.json");

    let original_content = fs::read_to_string(&package_json_path)
        .with_context(|| format!("Failed to read {}", package_json_path.display()))?;
    let mut package_json: serde_json::Value = serde_json::from_str(&original_content)?;

    let mut files = vec!["index_bg.wasm", "index.js", "snippets", "index.d.ts"];
    let mut side_effects = vec!["./index.js", "./snippets/*"];
    if out_dir.join("index_bg.js").exists() {
        files.push("index_bg.js");
        side_effects.push("./index_bg.js");
    }
    package_json["files"] = serde_json::json!(files);
    package_json["main"] = serde_json::Value::String("index.js".to_string());
    package_json["sideEffects"] = serde_json::json!(side_effects);

    let updated_content = serde_json::to_string_pretty(&package_json)?;
    fs::write(&package_json_path, updated_content)
        .with_context(|| format!("Failed to write {}", package_json_path.display()))?;
    Ok(())
}

pub fn main() -> Result<()> {
    env_logger::init();

    let args: Vec<_> = env::args().collect();
    if args.len() > 1 && (args[1].as_str() == "--version" || args[1].as_str() == "-v") {
        println!("{VERSION}");
        return Ok(());
    }
    if args.iter().any(|a| a == "--no-panic-recovery") {
        build::PBAR.warn("--no-panic-recovery is deprecated and has no effect");
    }

    let wasm_pack_opts = parse_wasm_pack_opts(env::args().skip(1))?;
    let mut builder = Build::try_from_opts(wasm_pack_opts)?;

    // IMPORTANT: Build output is always relative to the crate root discovered by
    // `Build::try_from_opts`, not the process current working directory.
    let out_dir = builder.out_dir.clone();

    // Acquire the build lock: waits for any concurrent build to finish,
    // then creates a fresh .tmp staging directory with a heartbeat thread.
    let lock = BuildLock::acquire(&out_dir)?;
    let staging_dir = lock.staging_dir().to_path_buf();

    // Point the builder at the staging directory
    builder.out_dir = staging_dir.clone();

    builder.init()?;

    let emscripten = builder.emscripten;
    // With panic=abort, wasm-bindgen only calls the abort handler that
    // condemns the isolate when it is forced to.
    if !emscripten {
        builder
            .extra_args
            .push("--force-enable-abort-handler".into());
    }
    builder.run()?;

    let with_coredump = env::var("COREDUMP").is_ok();
    if with_coredump {
        println!("Adding wasm coredump");
        wasm_coredump(&staging_dir)?;
    }

    producers::inject_workers_rs_sdk_metadata(&staging_dir, VERSION)?;

    if emscripten {
        let glue = staging_dir.join("index_bg.js");
        fs::rename(staging_dir.join("index.js"), &glue)?;
        let has_default = exports_default(&fs::read_to_string(&glue)?);
        if !has_default {
            build::PBAR.warn(
                "the Worker exports no default handlers. Export them with #[event(...)], \
                 #[entrypoint(default)] or #[wasm_bindgen(js_namespace = \"default\")]; \
                 top-level #[wasm_bindgen] functions are not handlers",
            );
        }
        fs::write(staging_dir.join("index.js"), emscripten_shim(has_default))?;
    }
    update_package_json(&staging_dir)?;

    remove_stale_sidecars(&out_dir, &staging_dir)?;
    // Swap staging entries into the real output directory and clean up.
    lock.finish()?;

    Ok(())
}

/// Whether emcc's glue defines `_default`, the object that exports in the
/// `default` JS namespace (handlers, an `#[entrypoint(default)]`) populate.
fn exports_default(glue: &str) -> bool {
    glue.contains("export var _default")
        || glue
            .split("export {")
            .skip(1)
            .filter_map(|rest| rest.split_once('}'))
            .any(|(names, _)| names.split(',').any(|name| name.trim() == "_default"))
}

/// The entry module. Without `_default` it re-exports only the classes: a
/// Worker of Durable Objects needs no default export, and a missing
/// `_default` would fail the bundle.
fn emscripten_shim(has_default: bool) -> String {
    let shim = include_str!("shim-emscripten.js");
    if has_default {
        shim.to_string()
    } else {
        shim.lines()
            .filter(|line| !line.contains("_default as default"))
            .map(|line| format!("{line}\n"))
            .collect()
    }
}

const INSTALL_HELP: &str = "In case you are missing the binary, you can install it using: `cargo install wasm-coredump-rewriter`";

fn wasm_coredump(out_dir: &Path) -> Result<()> {
    let coredump_flags = env::var("COREDUMP_FLAGS");
    let coredump_flags: Vec<&str> = if let Ok(flags) = &coredump_flags {
        flags.split(' ').collect()
    } else {
        vec![]
    };

    let mut child = Command::new("wasm-coredump-rewriter")
        .args(coredump_flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|err| {
            anyhow::anyhow!("failed to spawn wasm-coredump-rewriter: {err}\n\n{INSTALL_HELP}.")
        })?;

    let input_filename = output_path(out_dir, "index.wasm");

    let input_bytes = {
        let mut input = File::open(input_filename.clone())
            .map_err(|err| anyhow::anyhow!("failed to open input file: {err}"))?;

        let mut input_bytes = Vec::new();
        input
            .read_to_end(&mut input_bytes)
            .map_err(|err| anyhow::anyhow!("failed to open input file: {err}"))?;

        input_bytes
    };

    {
        let child_stdin = child.stdin.as_mut().unwrap();
        child_stdin
            .write_all(&input_bytes)
            .map_err(|err| anyhow::anyhow!("failed to write input file to rewriter: {err}"))?;
        // Close stdin to finish and avoid indefinite blocking
    }

    let output = child
        .wait_with_output()
        .map_err(|err| anyhow::anyhow!("failed to get rewriter's status: {err}"))?;

    if output.status.success() {
        // Open the input file again with truncate to write the output
        let mut f = fs::OpenOptions::new()
            .truncate(true)
            .write(true)
            .open(input_filename)
            .map_err(|err| anyhow::anyhow!("failed to open output file: {err}"))?;
        f.write_all(&output.stdout)
            .map_err(|err| anyhow::anyhow!("failed to write output file: {err}"))?;

        Ok(())
    } else {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(anyhow::anyhow!(format!(
            "failed to run Wasm coredump rewriter: {stdout}\n{stderr}"
        )))
    }
}

#[derive(Parser)]
struct BuildArgs {
    #[clap(flatten)]
    pub build_options: BuildOptions,
}

fn parse_wasm_pack_opts<I>(args: I) -> Result<BuildOptions>
where
    I: IntoIterator<Item = String>,
{
    // This is done instead of explicitly constructing
    // BuildOptions to preserve the behavior of appending
    // arbitrary arguments in `args`.
    let mut build_args = vec![
        env!("CARGO_BIN_NAME").to_owned(),
        "--no-typescript".to_owned(),
        "--target".to_owned(),
        "module".to_owned(),
        "--out-name".to_owned(),
        "index".to_owned(),
    ];

    build_args.extend(args);

    let command = BuildArgs::try_parse_from(build_args)?;
    Ok(command.build_options)
}

/// Remove the files an earlier build wrote beside its module, such as its
/// source map, that this build did not write: they describe another module.
fn remove_stale_sidecars(out_dir: &Path, staging_dir: &Path) -> Result<()> {
    for entry in fs::read_dir(out_dir)? {
        let name = entry?.file_name();
        if (name.to_string_lossy().starts_with("index_bg.wasm.") || name == "index_bg.js")
            && !staging_dir.join(&name).exists()
        {
            fs::remove_file(out_dir.join(&name))?;
        }
    }
    Ok(())
}

pub fn output_path(out_dir: &Path, name: impl AsRef<str>) -> PathBuf {
    out_dir.join(name.as_ref())
}

#[cfg(test)]
mod test {
    use super::{parse_wasm_pack_opts, remove_stale_sidecars};
    use std::fs;

    #[test]
    fn default_export_detection() {
        assert!(super::exports_default("  export var _default = {\n"));
        assert!(super::exports_default("export var _default={}"));
        assert!(super::exports_default("export { a, _default, b };"));
        assert!(!super::exports_default(
            "export function fetch(request, env, _ctx) {}\nexport { _emscripten_stack_get_base };"
        ));
    }

    #[test]
    fn shim_without_default_reexports_only_the_module() {
        let shim = super::emscripten_shim(false);
        assert!(shim.contains("export * from \"./index_bg.js\";"));
        assert!(!shim.contains("_default as default"));
        assert!(super::emscripten_shim(true).contains("_default as default"));
    }

    #[test]
    fn test_remove_stale_sidecars() {
        let dir = std::env::temp_dir().join(format!("wb-sidecars-{}", std::process::id()));
        let staging = dir.join(".tmp");
        fs::create_dir_all(&staging).unwrap();
        for name in [
            "index_bg.wasm",
            "index_bg.js",
            "index_bg.wasm.map",
            "index_bg.wasm.names",
        ] {
            fs::write(dir.join(name), "").unwrap();
        }
        fs::write(staging.join("index_bg.wasm.map"), "").unwrap();
        remove_stale_sidecars(&dir, &staging).unwrap();
        assert!(dir.join("index_bg.wasm").exists());
        assert!(dir.join("index_bg.wasm.map").exists());
        assert!(!dir.join("index_bg.wasm.names").exists());
        assert!(!dir.join("index_bg.js").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_wasm_pack_args_build_arg() {
        let args = vec!["--release".to_owned()];
        let result = parse_wasm_pack_opts(args);
        assert!(result.is_ok());
    }

    #[test]
    fn test_out_dir_default() {
        let args: Vec<String> = vec![];
        let result = parse_wasm_pack_opts(args).unwrap();
        assert_eq!(result.out_dir, "build");
    }

    #[test]
    fn test_out_dir_override() {
        let args = vec!["--out-dir".to_owned(), "dist/worker".to_owned()];
        let result = parse_wasm_pack_opts(args).unwrap();
        assert_eq!(result.out_dir, "dist/worker");
    }
}

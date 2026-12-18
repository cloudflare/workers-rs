use std::{
    env,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result};
use clap::Parser;

const SHIM_FILE: &str = include_str!("./js/shim.js");
const SHIM_UNWIND_FILE: &str = include_str!("./js/shim-unwind.js");
const SHIM_PLAIN_FILE: &str = include_str!("./js/shim-plain.js");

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

    package_json["files"] = serde_json::json!([
        "index_bg.wasm",
        "index.js",
        "index_bg.js",
        "snippets",
        "index.d.ts"
    ]);
    package_json["main"] = serde_json::Value::String("index.js".to_string());
    package_json["sideEffects"] =
        serde_json::json!(["./index.js", "./index_bg.js", "./snippets/*"]);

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
    let no_panic_recovery = args.iter().any(|a| a == "--no-panic-recovery");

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
    if !emscripten && !no_panic_recovery {
        builder.extra_args.extend_from_slice(&[
            "--experimental-reset-state-function".into(),
            "--force-enable-abort-handler".into(),
        ]);
    }
    builder.run()?;

    let with_coredump = env::var("COREDUMP").is_ok();
    if with_coredump {
        println!("Adding wasm coredump");
        wasm_coredump(&staging_dir)?;
    }

    producers::inject_workers_rs_sdk_metadata(&staging_dir, VERSION)?;

    let wrappers = if emscripten {
        ExportWrappers::DurableObject
    } else if no_panic_recovery {
        ExportWrappers::Plain
    } else {
        ExportWrappers::Recovery
    };
    let (shim_template, panic_recovery) = match wrappers {
        ExportWrappers::Recovery if builder.panic_unwind => (SHIM_UNWIND_FILE, false),
        ExportWrappers::Recovery => (SHIM_FILE, true),
        _ => (SHIM_PLAIN_FILE, false),
    };
    let (imports, handlers) = generate_handlers(&staging_dir, panic_recovery)?;
    let shim = shim_template
        .replace("$IMPORTS", imports)
        .replace("$HANDLERS", &handlers);
    let shim_path = output_path(&staging_dir, "shim.js");
    fs::write(&shim_path, shim)
        .with_context(|| format!("Failed to write {}", shim_path.display()))?;

    add_export_wrappers(&staging_dir, wrappers)?;

    update_package_json(&staging_dir)?;

    // The shim becomes the entry point, importing the generated module.
    fs::rename(
        output_path(&staging_dir, "index.js"),
        output_path(&staging_dir, "index_bg.js"),
    )?;
    fs::rename(shim_path, output_path(&staging_dir, "index.js"))?;

    create_wrapper_alias(&staging_dir)?;

    remove_stale_sidecars(&out_dir, &staging_dir)?;
    // Swap staging entries into the real output directory and clean up.
    lock.finish()?;

    Ok(())
}

fn generate_handlers(out_dir: &Path, panic_recovery: bool) -> Result<(&'static str, String)> {
    let index_path = output_path(out_dir, "index.js");
    let content = fs::read_to_string(&index_path)
        .with_context(|| format!("Failed to read {}", index_path.display()))?;

    Ok(generate_handlers_from_content(&content, panic_recovery))
}

fn generate_handlers_from_content(content: &str, panic_recovery: bool) -> (&'static str, String) {
    generate_handlers_from_content_with_options(
        content,
        panic_recovery,
        env::var("RUN_TO_COMPLETION").is_ok(),
    )
}

fn generate_handlers_from_content_with_options(
    content: &str,
    panic_recovery: bool,
    run_to_completion: bool,
) -> (&'static str, String) {
    // Extract ESM function exports from the wasm-bindgen generated output.
    // This code is specialized to what wasm-bindgen outputs for ESM and is therefore
    // brittle to upstream changes. It is comprehensive to current output patterns though.
    // TODO: Convert this to Wasm binary exports analysis for entry point detection instead.
    // Emscripten output indents (or minifies) the wasm-bindgen exports.
    let mut func_names = Vec::new();
    for line in export_decls(content) {
        if let Some(rest) = line
            .strip_prefix("export function")
            .or_else(|| line.strip_prefix("export async function"))
        {
            if let Some(bracket_pos) = rest.find("(") {
                let func_name = rest[..bracket_pos].trim();
                // strip the exported function (we re-wrap all handlers)
                if !SYSTEM_FNS.contains(&func_name) {
                    func_names.push(func_name);
                }
            }
        } else if let Some(rest) = line.strip_prefix("export {") {
            if let Some(as_pos) = rest.find(" as ") {
                let rest = &rest[as_pos + 4..];
                if let Some(brace_pos) = rest.find("}") {
                    let func_name = rest[..brace_pos].trim();
                    if !SYSTEM_FNS.contains(&func_name) {
                        func_names.push(func_name);
                    }
                }
            }
        }
    }

    let has_tcp_connect = func_names.contains(&"connect");
    let has_udp_connect = func_names.contains(&"connect_udp");
    // Export a plain handler object when only standard module handlers are present so
    // workerd invokes `Entrypoint.<handler>(arg, env, ctx)` directly instead of
    // constructing a new `WorkerEntrypoint` subclass instance on every request.
    let use_plain_object = !func_names.is_empty()
        && !has_tcp_connect
        && !has_udp_connect
        && func_names
            .iter()
            .all(|f| matches!(*f, "fetch" | "queue" | "scheduled" | "email"));

    let (imports, mut handlers) = if use_plain_object {
        ("", String::from("const Entrypoint = {};\n"))
    } else {
        (
            "import { WorkerEntrypoint } from \"cloudflare:workers\";\n",
            String::from("class Entrypoint extends WorkerEntrypoint {}\n"),
        )
    };

    for func_name in func_names {
        if func_name == "connect" || func_name == "connect_udp" {
            continue;
        }
        if use_plain_object {
            if func_name == "fetch" && run_to_completion {
                if panic_recovery {
                    handlers += "Entrypoint.fetch = async function fetch(request, env, ctx) {
  checkReinitialize();
  try {
    let response = handleResult(exports.fetch(request, env, ctx));
    ctx.waitUntil(response);
    return response;
  } catch (e) {
    handleMaybeCritical(e);
    throw e;
  }
}
";
                } else {
                    handlers += "Entrypoint.fetch = async function fetch(request, env, ctx) {
  let response = exports.fetch(request, env, ctx);
  ctx.waitUntil(response);
  return response;
}
";
                }
            } else if panic_recovery {
                handlers += &format!(
                    "Entrypoint.{func_name} = function {func_name}(arg, env, ctx) {{
  checkReinitialize();
  try {{
    return handleResult(exports.{func_name}(arg, env, ctx));
  }} catch (e) {{
    handleMaybeCritical(e);
    throw e;
  }}
}}
"
                );
            } else {
                handlers += &format!("Entrypoint.{func_name} = exports.{func_name};\n");
            }
            continue;
        }
        if func_name == "fetch" && run_to_completion {
            if panic_recovery {
                handlers += "Entrypoint.prototype.fetch = async function fetch(request) {
  checkReinitialize();
  try {
    let response = handleResult(exports.fetch(request, this.env, this.ctx));
    this.ctx.waitUntil(response);
    return response;
  } catch (e) {
    handleMaybeCritical(e);
    throw e;
  }
}
";
            } else {
                handlers += "Entrypoint.prototype.fetch = async function fetch(request) {
  let response = exports.fetch(request, this.env, this.ctx);
  this.ctx.waitUntil(response);
  return response;
}
";
            }
        } else if func_name == "fetch"
            || func_name == "queue"
            || func_name == "scheduled"
            || func_name == "email"
        {
            // TODO: Switch these over to https://github.com/wasm-bindgen/wasm-bindgen/pull/4757
            // once that lands.
            if panic_recovery {
                handlers += &format!(
                    "Entrypoint.prototype.{func_name} = function {func_name} (arg) {{
  checkReinitialize();
  try {{
    return handleResult(exports.{func_name}.call(this, arg, this.env, this.ctx));
  }} catch (e) {{
    handleMaybeCritical(e);
    throw e;
  }}
}}
"
                );
            } else {
                handlers += &format!(
                    "Entrypoint.prototype.{func_name} = function {func_name} (arg) {{
  return exports.{func_name}.call(this, arg, this.env, this.ctx);
}}
"
                );
            }
        } else if panic_recovery {
            handlers += &format!(
                "Entrypoint.prototype.{func_name} = function (...args) {{
  checkReinitialize();
  try {{
    return handleResult(exports.{func_name}.apply(this, args));
  }} catch (e) {{
    handleMaybeCritical(e);
    throw e;
  }}
}}
"
            );
        } else {
            handlers += &format!("Entrypoint.prototype.{func_name} = exports.{func_name};\n");
        }
    }

    // TCP and UDP connections share a single `connect` entrypoint, dispatched by socket protocol.
    match (has_tcp_connect, has_udp_connect, panic_recovery) {
        (true, true, true) => {
            handlers += "Entrypoint.prototype.connect = function connect (arg) {
  checkReinitialize();
  try {
    if (arg.protocol === \"udp\") {
      return handleResult(exports.connect_udp.call(this, arg, this.env, this.ctx));
    } else {
      return handleResult(exports.connect.call(this, arg, this.env, this.ctx));
    }
  } catch (e) {
    handleMaybeCritical(e);
    throw e;
  }
}
";
        }
        (true, true, false) => {
            handlers += "Entrypoint.prototype.connect = function connect (arg) {
  if (arg.protocol === \"udp\") {
    return exports.connect_udp.call(this, arg, this.env, this.ctx);
  } else {
    return exports.connect.call(this, arg, this.env, this.ctx);
  }
}
";
        }
        (true, false, true) => {
            handlers += "Entrypoint.prototype.connect = function connect (arg) {
  checkReinitialize();
  try {
    if (arg.protocol === \"udp\") {
      throw new TypeError(\"No UDP connect handler is defined\");
    } else {
      return handleResult(exports.connect.call(this, arg, this.env, this.ctx));
    }
  } catch (e) {
    handleMaybeCritical(e);
    throw e;
  }
}
";
        }
        (true, false, false) => {
            handlers += "Entrypoint.prototype.connect = function connect (arg) {
  if (arg.protocol === \"udp\") {
    throw new TypeError(\"No UDP connect handler is defined\");
  } else {
    return exports.connect.call(this, arg, this.env, this.ctx);
  }
}
";
        }
        (false, true, true) => {
            handlers += "Entrypoint.prototype.connect = function connect (arg) {
  checkReinitialize();
  try {
    if (arg.protocol === \"udp\") {
      return handleResult(exports.connect_udp.call(this, arg, this.env, this.ctx));
    } else {
      throw new TypeError(\"No TCP connect handler is defined\");
    }
  } catch (e) {
    handleMaybeCritical(e);
    throw e;
  }
}
";
        }
        (false, true, false) => {
            handlers += "Entrypoint.prototype.connect = function connect (arg) {
  if (arg.protocol === \"udp\") {
    return exports.connect_udp.call(this, arg, this.env, this.ctx);
  } else {
    throw new TypeError(\"No TCP connect handler is defined\");
  }
}
";
        }
        (false, false, _) => {}
    }

    (imports, handlers)
}

#[cfg(test)]
mod handler_tests {
    use super::{generate_handlers_from_content, generate_handlers_from_content_with_options};

    #[test]
    fn generates_tcp_and_udp_connect_dispatch() {
        for panic_recovery in [false, true] {
            let (imports, handlers) = generate_handlers_from_content(
                "export function connect() {}\nexport function connect_udp() {}\n",
                panic_recovery,
            );
            assert!(imports.contains("WorkerEntrypoint"));
            assert!(handlers.contains("class Entrypoint extends WorkerEntrypoint"));
            assert!(handlers.contains("arg.protocol === \"udp\""));
            assert!(handlers.contains("exports.connect_udp.call"));
            assert!(handlers.contains("exports.connect.call"));
            assert!(!handlers.contains("Entrypoint.prototype.connect_udp"));
            assert_eq!(handlers.contains("checkReinitialize()"), panic_recovery);
            assert_eq!(handlers.contains("handleMaybeCritical(e)"), panic_recovery);
            assert_eq!(handlers.contains("handleResult("), panic_recovery);
        }
    }

    #[test]
    fn generates_udp_only_connect_handler() {
        for panic_recovery in [false, true] {
            let (imports, handlers) = generate_handlers_from_content(
                "export function connect_udp() {}\n",
                panic_recovery,
            );
            assert!(imports.contains("WorkerEntrypoint"));
            assert!(handlers.contains("Entrypoint.prototype.connect ="));
            assert!(handlers.contains("arg.protocol === \"udp\""));
            assert!(handlers.contains("No TCP connect handler is defined"));
            assert!(handlers.contains("exports.connect_udp.call"));
            assert_eq!(handlers.contains("checkReinitialize()"), panic_recovery);
            assert_eq!(handlers.contains("handleMaybeCritical(e)"), panic_recovery);
        }
    }

    #[test]
    fn generates_tcp_only_connect_handler() {
        for panic_recovery in [false, true] {
            let (imports, handlers) =
                generate_handlers_from_content("export function connect() {}\n", panic_recovery);
            assert!(imports.contains("WorkerEntrypoint"));
            assert!(handlers.contains("arg.protocol === \"udp\""));
            assert!(handlers.contains("No UDP connect handler is defined"));
            assert!(handlers.contains("exports.connect.call"));
            assert_eq!(handlers.contains("checkReinitialize()"), panic_recovery);
            assert_eq!(handlers.contains("handleMaybeCritical(e)"), panic_recovery);
        }
    }

    #[test]
    fn generates_plain_object_for_standard_handlers() {
        let (imports, with_recovery) = generate_handlers_from_content_with_options(
            "export function fetch() {}\nexport function queue() {}\nexport function scheduled() {}\nexport function email() {}\n",
            true,
            false,
        );
        assert!(imports.is_empty());
        assert!(with_recovery.contains("const Entrypoint = {};"));
        assert!(!with_recovery.contains("WorkerEntrypoint"));
        for name in ["fetch", "queue", "scheduled", "email"] {
            assert!(with_recovery.contains(&format!(
                "Entrypoint.{name} = function {name}(arg, env, ctx)"
            )));
            assert!(with_recovery.contains(&format!("handleResult(exports.{name}(arg, env, ctx))")));
        }

        let (imports, without_recovery) = generate_handlers_from_content_with_options(
            "export function fetch() {}\n",
            false,
            false,
        );
        assert!(imports.is_empty());
        assert!(without_recovery.contains("const Entrypoint = {};"));
        assert!(without_recovery.contains("Entrypoint.fetch = exports.fetch;"));
    }

    #[test]
    fn generates_event_and_rpc_handlers_with_panic_recovery() {
        let (imports, handlers) = generate_handlers_from_content_with_options(
            "export function fetch() {}\nexport function queue() {}\nexport function scheduled() {}\nexport function my_rpc() {}\n",
            true,
            false,
        );
        assert!(imports.contains("WorkerEntrypoint"));
        assert!(handlers.contains("class Entrypoint extends WorkerEntrypoint"));
        for name in ["fetch", "queue", "scheduled"] {
            assert!(handlers.contains(&format!(
                "Entrypoint.prototype.{name} = function {name} (arg)"
            )));
            assert!(handlers.contains(&format!(
                "handleResult(exports.{name}.call(this, arg, this.env, this.ctx))"
            )));
        }
        assert!(handlers.contains("Entrypoint.prototype.my_rpc = function (...args)"));
        assert!(handlers.contains("handleResult(exports.my_rpc.apply(this, args))"));
        assert!(handlers.contains("checkReinitialize()"));
        assert!(handlers.contains("handleMaybeCritical(e)"));
    }

    #[test]
    fn generates_event_and_rpc_handlers_without_panic_recovery() {
        let (imports, handlers) = generate_handlers_from_content_with_options(
            "export function fetch() {}\nexport function my_rpc() {}\n",
            false,
            false,
        );
        assert!(imports.contains("WorkerEntrypoint"));
        assert!(handlers.contains("Entrypoint.prototype.fetch = function fetch (arg)"));
        assert!(handlers.contains("exports.fetch.call(this, arg, this.env, this.ctx)"));
        assert!(handlers.contains("Entrypoint.prototype.my_rpc = exports.my_rpc;"));
        assert!(!handlers.contains("checkReinitialize()"));
        assert!(!handlers.contains("handleMaybeCritical(e)"));
        assert!(!handlers.contains("handleResult("));
    }

    #[test]
    fn generates_run_to_completion_fetch_handler() {
        let (imports, with_recovery) =
            generate_handlers_from_content_with_options("export function fetch() {}\n", true, true);
        assert!(imports.is_empty());
        assert!(
            with_recovery.contains("Entrypoint.fetch = async function fetch(request, env, ctx)")
        );
        assert!(with_recovery.contains("checkReinitialize()"));
        assert!(with_recovery.contains("handleResult(exports.fetch(request, env, ctx))"));
        assert!(with_recovery.contains("ctx.waitUntil(response)"));
        assert!(with_recovery.contains("handleMaybeCritical(e)"));

        let (imports, without_recovery) = generate_handlers_from_content_with_options(
            "export function fetch() {}\n",
            false,
            true,
        );
        assert!(imports.is_empty());
        assert!(
            without_recovery.contains("Entrypoint.fetch = async function fetch(request, env, ctx)")
        );
        assert!(without_recovery.contains("exports.fetch(request, env, ctx)"));
        assert!(without_recovery.contains("ctx.waitUntil(response)"));
        assert!(!without_recovery.contains("checkReinitialize()"));
        assert!(!without_recovery.contains("handleMaybeCritical(e)"));

        let (imports, with_rpc) = generate_handlers_from_content_with_options(
            "export function fetch() {}\nexport function my_rpc() {}\n",
            true,
            true,
        );
        assert!(imports.contains("WorkerEntrypoint"));
        assert!(with_rpc.contains("Entrypoint.prototype.fetch = async function fetch(request)"));
        assert!(with_rpc.contains("this.ctx.waitUntil(response)"));
    }
}

static SYSTEM_FNS: &[&str] = &["__wbg_reset_state", "__worker_init_state"];

/// Each `export` declaration in the module text, starting at the keyword,
/// whether the module is one declaration per line or minified.
fn export_decls(content: &str) -> impl Iterator<Item = &str> {
    content.match_indices("export ").filter_map(move |(i, _)| {
        let boundary = i == 0
            || content[..i]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_whitespace() || c == ';' || c == '}');
        boundary.then(|| &content[i..])
    })
}

/// How the shim re-exports the classes of the generated module.
#[derive(Clone, Copy)]
enum ExportWrappers {
    /// Proxied, to reconstruct instances after a critical error reset.
    Recovery,
    Plain,
    /// The runtime only exposes RPC on classes deriving from DurableObject.
    DurableObject,
}

fn add_export_wrappers(out_dir: &Path, wrappers: ExportWrappers) -> Result<()> {
    let index_path = output_path(out_dir, "index.js");
    let content = fs::read_to_string(&index_path)
        .with_context(|| format!("Failed to read {}", index_path.display()))?;

    let mut class_names = Vec::new();
    for line in export_decls(&content) {
        // Emscripten output declares classes as `export var Name = class Name {`.
        if let Some(rest) = line.strip_prefix("export class ") {
            if let Some(brace_pos) = rest.find("{") {
                let class_name = rest[..brace_pos].trim();
                class_names.push(class_name.to_string());
            }
        } else if let Some(rest) = line.strip_prefix("export var ") {
            if let Some((class_name, def)) = rest.split_once("=") {
                if def.trim_start().starts_with("class") {
                    class_names.push(class_name.trim().to_string());
                }
            }
        }
    }

    let shim_path = output_path(out_dir, "shim.js");
    let mut output = fs::read_to_string(&shim_path)
        .with_context(|| format!("Failed to read {}", shim_path.display()))?;
    if matches!(wrappers, ExportWrappers::DurableObject) {
        output.push_str("import { DurableObject } from \"cloudflare:workers\";\n");
    }
    for class_name in class_names {
        output.push_str(&match wrappers {
            ExportWrappers::Recovery => format!(
                "export const {class_name} = new Proxy(exports.{class_name}, classProxyHooks);\n"
            ),
            ExportWrappers::Plain => {
                format!("export const {class_name} = exports.{class_name};\n")
            }
            ExportWrappers::DurableObject => format!(
                "Object.setPrototypeOf(exports.{class_name}.prototype, DurableObject.prototype);\n\
                 Object.setPrototypeOf(exports.{class_name}, DurableObject);\n\
                 export const {class_name} = exports.{class_name};\n"
            ),
        });
    }
    fs::write(&shim_path, output)
        .with_context(|| format!("Failed to write {}", shim_path.display()))?;
    Ok(())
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

fn create_wrapper_alias(out_dir: &Path) -> Result<()> {
    let shim_content = "// Use index.js directly, this file provided for backwards compat
// with former shim.mjs only.
export * from '../index.js';
export { default } from '../index.js';
";
    let worker_dir = output_path(out_dir, "worker");
    fs::create_dir_all(&worker_dir)
        .with_context(|| format!("Failed to create directory {}", worker_dir.display()))?;
    let shim_path = output_path(out_dir, "worker/shim.mjs");
    fs::write(&shim_path, shim_content)
        .with_context(|| format!("Failed to write {}", shim_path.display()))?;
    Ok(())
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
        if name.to_string_lossy().starts_with("index_bg.wasm.") && !staging_dir.join(&name).exists()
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
    fn test_remove_stale_sidecars() {
        let dir = std::env::temp_dir().join(format!("wb-sidecars-{}", std::process::id()));
        let staging = dir.join(".tmp");
        fs::create_dir_all(&staging).unwrap();
        for name in ["index_bg.wasm", "index_bg.wasm.map", "index_bg.wasm.names"] {
            fs::write(dir.join(name), "").unwrap();
        }
        fs::write(staging.join("index_bg.wasm.map"), "").unwrap();
        remove_stale_sidecars(&dir, &staging).unwrap();
        assert!(dir.join("index_bg.wasm").exists());
        assert!(dir.join("index_bg.wasm.map").exists());
        assert!(!dir.join("index_bg.wasm.names").exists());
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

//! `#[worker::pre_init]` for `--emscripten` builds.
//!
//! emcc runs wasm-bindgen during the link, with arguments of its own. The
//! macro lists the pre-init exports in a custom section, from which
//! wasm-bindgen wires them for Emscripten: they run from an export the glue's
//! init callback calls before wasm-bindgen's start function, and a call to
//! one of wasm-bindgen's imports, or a change to a mutable global or a
//! table's size, aborts naming the function. That is the build without a
//! snapshot.
//!
//! With `WASM_BINDGEN_PRE_INIT_SNAPSHOT` set for the link, the glue also
//! hands a snapshot of the memory to a function at
//! `globalThis[Symbol.for("wasm-bindgen.pre-init-snapshot")]` right after the
//! pre-init functions ran, and stops. This step loads the glue in Node with
//! that hook set (see `emscripten_pre_init.mjs`), so Emscripten's own JS
//! answers the C runtime's imports (heap growth, clocks, random numbers). It
//! does that twice, with the clocks, time zone and working directory changed
//! between the runs, and keeps the snapshot only if both runs took the same
//! one: a pre-init whose result depends on one of those answers fails the
//! build, naming the import. Random numbers are drawn from a hash of the
//! module in both runs, so they are kept and the build is reproducible.
//!
//! `wasm-bindgen --experimental-pre-init-write-snapshot` then writes the
//! snapshot into the module, moving its source map with the code, and
//! wasm-opt drops what only pre-init reached and folds away the checks on
//! wasm-bindgen's imports, which nothing sets any more.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::build::PBAR;

/// The `Symbol.for` key of the function wasm-bindgen's glue hands the
/// snapshot to. Only the glue of a build with pre-init functions, linked
/// with `WASM_BINDGEN_PRE_INIT_SNAPSHOT`, has it.
const SNAPSHOT_HOOK: &str = "wasm-bindgen.pre-init-snapshot";

const RUNNER: &str = include_str!("emscripten_pre_init.mjs");

/// What the snapshot step needs to know about the build.
pub struct Inputs<'a> {
    /// The directory with emcc's output, renamed to `{prefix}.js` and
    /// `{prefix}_bg.wasm`, and its snippets.
    pub out_dir: &'a Path,
    pub prefix: &'a str,
    /// Where the step keeps its files.
    pub work_dir: &'a Path,
    /// The wasm-bindgen CLI emcc ran, which writes the snapshot.
    pub bindgen: &'a Path,
    /// The directory with the `wasm-opt` emcc used.
    pub binaryen_bin: &'a Path,
    /// The directory with emcc's `node_modules`, which has its JS parser.
    pub emscripten_dir: &'a Path,
    /// Whether `{prefix}_bg.wasm.map` is the module's source map.
    pub source_map: bool,
}

/// Takes the snapshot of the module emcc built, if it has pre-init
/// functions. Returns whether it did.
pub fn run(inputs: &Inputs) -> Result<bool> {
    let glue_path = inputs.out_dir.join(format!("{}.js", inputs.prefix));
    let glue = fs::read_to_string(&glue_path)
        .with_context(|| format!("Failed to read {}", glue_path.display()))?;
    if !glue.contains(SNAPSHOT_HOOK) {
        return Ok(false);
    }
    if !crate::pre_init::take_emscripten_snapshot()? {
        return Ok(false);
    }
    PBAR.info("Taking the #[pre_init] snapshot...");
    let started = Instant::now();

    let work = inputs.work_dir;
    if work.exists() {
        fs::remove_dir_all(work).with_context(|| format!("Failed to clear {}", work.display()))?;
    }
    fs::create_dir_all(work)?;
    let [first, second] = run_twice(inputs)?;
    if first.snapshot != second.snapshot {
        bail!("{}", nondeterminism(&first.calls, &second.calls));
    }
    if first.drew_random {
        PBAR.info(
            "#[pre_init] drew random numbers, which the snapshot keeps: every instance starts \
             with them (Rust's hash maps seed themselves from them). Don't make secrets in \
             pre-init.",
        );
    }

    let wasm = inputs.out_dir.join(format!("{}_bg.wasm", inputs.prefix));
    let snapshot = work.join("snapshot.bin");
    fs::write(&snapshot, &first.snapshot)?;
    let mut write = Command::new(inputs.bindgen);
    write
        .arg("--experimental-pre-init-write-snapshot")
        .arg(&snapshot)
        .arg(&wasm);
    let map = wasm.with_extension("wasm.map");
    if inputs.source_map && map.is_file() {
        write.arg("--experimental-pre-init-source-map").arg(&map);
    }
    let output = write
        .output()
        .with_context(|| format!("Failed to run {}", inputs.bindgen.display()))?;
    if !output.status.success() {
        bail!(
            "wasm-bindgen couldn't write the #[pre_init] snapshot into {}: {}",
            wasm.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    fs::remove_dir_all(work).with_context(|| format!("Failed to remove {}", work.display()))?;

    // Nothing calls the pre-init functions or writes the flag wasm-bindgen's
    // import checks read any more: let wasm-opt fold the checks, drop the
    // functions and the emptied export's `nop`s.
    let args = crate::build::wasm_opt_args(vec![
        "--simplify-globals-optimizing".into(),
        "--vacuum".into(),
        "--remove-unused-module-elements".into(),
    ]);
    crate::build::wasm_opt_run(
        &inputs.binaryen_bin.join("wasm-opt"),
        inputs.out_dir,
        &args,
        inputs.source_map,
    )?;
    PBAR.info(&format!(
        "Took the #[pre_init] snapshot in {:.1}s",
        started.elapsed().as_secs_f64()
    ));
    Ok(true)
}

/// A call the module made to one of the glue's imports while pre-init ran.
#[derive(Deserialize, PartialEq, Debug)]
struct Call {
    import: String,
    args: Vec<String>,
    result: String,
    memory: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunnerState {
    calls: Vec<Call>,
    drew_random: bool,
}

struct State {
    snapshot: Vec<u8>,
    calls: Vec<Call>,
    drew_random: bool,
}

/// Runs the glue in two environments at once, and returns the snapshot
/// each run took.
fn run_twice(inputs: &Inputs) -> Result<[State; 2]> {
    let node = crate::pre_init::node();
    let work = inputs.work_dir;
    let runner = work.join("runner.mjs");
    fs::write(&runner, RUNNER)?;
    let glue_name = format!("{}.js", inputs.prefix);
    let wasm_name = format!("{}_bg.wasm", inputs.prefix);

    let mut children = Vec::new();
    for seed in [1u32, 2] {
        let dir = work.join(format!("run-{seed}"));
        let app = dir.join("app");
        fs::create_dir_all(&app)?;
        fs::copy(inputs.out_dir.join(&glue_name), app.join(&glue_name))?;
        fs::copy(inputs.out_dir.join(&wasm_name), app.join(&wasm_name))?;
        let snippets = inputs.out_dir.join("snippets");
        if snippets.is_dir() {
            crate::build::copy_dir(&snippets, &app.join("snippets"))?;
        }
        fs::write(app.join("package.json"), r#"{"type":"module"}"#)?;
        let config = serde_json::json!({
            "glue": app.join(&glue_name),
            "hook": SNAPSHOT_HOOK,
            "seed": seed,
            "wasm": app.join(&wasm_name),
            "acorn": inputs.emscripten_dir.join("node_modules"),
            "out": { "snapshot": dir.join("snapshot.bin"), "state": dir.join("state.json") },
        });
        let config_path = dir.join("config.json");
        fs::write(&config_path, serde_json::to_vec(&config)?)?;
        let child = Command::new(&node)
            .arg(&runner)
            .arg(&config_path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| {
                format!(
                    "pre-init runs the module in Node at build time, and `{}` couldn't be run \
                     (set NODE_BIN, or WORKER_BUILD_PRE_INIT=0 to run it at instantiation)",
                    node.display()
                )
            })?;
        children.push((dir, child));
    }

    let mut states = Vec::new();
    let mut failure = None;
    for (dir, child) in children {
        let output = child.wait_with_output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            failure.get_or_insert_with(|| stderr.trim().to_string());
            continue;
        }
        let state: RunnerState = serde_json::from_slice(&fs::read(dir.join("state.json"))?)?;
        states.push(State {
            snapshot: fs::read(dir.join("snapshot.bin"))?,
            calls: state.calls,
            drew_random: state.drew_random,
        });
    }
    if let Some(message) = failure {
        bail!("{}", crate::pre_init::describe_exports(&message));
    }
    let second = states.pop().unwrap();
    let first = states.pop().unwrap();
    Ok([first, second])
}

/// Why two runs took different snapshots, naming the first import whose
/// answer differed between them.
fn nondeterminism(first: &[Call], second: &[Call]) -> String {
    let what = "A snapshot would keep the build machine's answer for every instance of the \
                Worker. Move this work to the request path, or keep pre-init to Wasm code that \
                doesn't ask the runtime for the time or the environment.";
    for (a, b) in first.iter().zip(second) {
        if a.import != b.import {
            return format!(
                "pre-init's result isn't reproducible: two runs made different calls ({} and \
                 {}). {what}",
                a.import, b.import
            );
        }
        if a != b {
            return format!(
                "pre-init's result isn't reproducible: it depends on what {} answered, which \
                 changed between two runs (they change the clocks, time zone and working \
                 directory). {what}",
                a.import
            );
        }
    }
    if first.len() != second.len() {
        return format!(
            "pre-init's result isn't reproducible: two runs made {} and {} calls to the \
             runtime. {what}",
            first.len(),
            second.len()
        );
    }
    format!("pre-init's result isn't reproducible: two runs left different memory. {what}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(import: &str, result: &str) -> Call {
        Call {
            import: import.into(),
            args: Vec::new(),
            result: result.into(),
            memory: "m".into(),
        }
    }

    #[test]
    fn nondeterminism_names_the_first_import_that_answered_differently() {
        let first = [
            call("_emscripten_get_heap_max", "1"),
            call("_clock_time_get", "5"),
        ];
        let second = [
            call("_emscripten_get_heap_max", "1"),
            call("_clock_time_get", "6"),
        ];
        let message = nondeterminism(&first, &second);
        assert!(
            message.contains("depends on what _clock_time_get answered"),
            "{message}"
        );
    }

    #[test]
    fn nondeterminism_without_a_differing_call_blames_the_memory() {
        let calls = [call("_emscripten_get_heap_max", "1")];
        assert!(nondeterminism(&calls, &calls).contains("left different memory"));
        assert!(nondeterminism(&calls, &[]).contains("made 1 and 0 calls"));
    }

    #[test]
    fn a_build_without_the_hook_takes_no_snapshot() {
        let dir =
            std::env::temp_dir().join(format!("worker-build-pre-init-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("app.js"), "export default {};").unwrap();
        let taken = run(&Inputs {
            out_dir: &dir,
            prefix: "app",
            work_dir: &dir.join("work"),
            bindgen: Path::new("wasm-bindgen"),
            binaryen_bin: Path::new("bin"),
            emscripten_dir: Path::new("emscripten"),
            source_map: false,
        })
        .unwrap();
        let work_exists = dir.join("work").exists();
        fs::remove_dir_all(&dir).unwrap();
        assert!(!taken);
        assert!(!work_exists);
    }
}

//! Emscripten toolchain provisioning for `--emscripten` builds.
//!
//! A pinned Emscripten build is installed under the worker-build cache
//! directory and any patches in `worker-build/patches/emscripten/` are applied
//! to its frontend. Patches are backports the Rust link depends on that the
//! pin does not yet contain; each is dropped when the pin moves past it.

use crate::binary::{cache_root, download};
use crate::build::PBAR;
use crate::emoji::{CONFIG, DOWN_ARROW};
use crate::versions::{CUR_EMSCRIPTEN_VERSION, CUR_EMSDK_VERSION};
use anyhow::{anyhow, bail, Context, Result};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const PATCHES: &[(&str, &str)] = &[];

const STAMP: &str = ".worker-build-patches";

/// Codegen flags for every target crate.
pub const RUSTFLAGS: &[&str] = &[
    "-Crelocation-model=static",
    // exnref exception handling throughout: EMCC_CFLAGS gives the C side
    // `-fwasm-exceptions -sWASM_LEGACY_EXCEPTIONS=0`, the prebuilt std is
    // translated at link. V8 rejects a module mixing the two encodings.
    "-Cllvm-args=-wasm-use-legacy-eh=false",
];

/// Added when the `worker/experimental_tokio` feature is enabled: it builds on Tokio's
/// host-driven event loop and wasm-bindgen's `experimental_tokio` exports,
/// both unstable.
pub const TOKIO_RUSTFLAGS: &[&str] = &["--cfg=tokio_unstable", "--cfg=wasm_bindgen_unstable_tokio"];

/// emcc settings for the final link. Kept out of EMCC_CFLAGS so they do not
/// reach C compiles of crates like `ring`, where `-Werror` makes an unused link
/// setting fatal.
pub const LINK_ARGS: &[&str] = &[
    "-sBINARYEN_EXTRA_PASSES=--translate-to-exnref",
    "-sWASM_BINDGEN",
    "-sMODULARIZE=instance",
    "-sEXPORT_ES6",
    "-sAUTO_INIT",
    "-sSOURCE_PHASE_IMPORTS",
    "-sENVIRONMENT=node",
    "-sNODERAWSOCKETS",
    // With assertions on, shell.js auto-detects the environment at runtime and
    // misdetects workerd (which exposes WorkerGlobalScope) as a web worker.
    "-sASSERTIONS=0",
    "-sALLOW_MEMORY_GROWTH=1",
    // Match the 1MB stack of wasm32-unknown-unknown builds over emcc's 64KB
    // default, which async state machines in debug builds readily exceed.
    "-sSTACK_SIZE=1MB",
    // emcc strips the producers section by default; keep the language and
    // processed-by entries the toolchain records in it.
    "-sEMIT_PRODUCERS_SECTION=1",
    // The runtime finds the CPU-limit signal and termination flag through these
    // exported globals. emcc exports only functions, so name them for wasm-ld.
    // Nothing reads `__instance_terminated` on Emscripten yet (wasm-bindgen's
    // catch handler skips it there); it is exported to match other targets.
    "-Wl,--export-if-defined=__instance_signal",
    "-Wl,--export-if-defined=__instance_terminated",
    // Optimized links otherwise put static data below the stack, where a
    // stack overflow overwrites it, the abort handler included, before it
    // traps. Below the stack is only the end of memory.
    "-Wl,--stack-first",
    // The abort hook resets the stack pointer with these after an overflow.
    "-Wl,--export=_emscripten_stack_restore",
    "-Wl,--export=emscripten_stack_get_base",
    // The runtime looks those globals up by export name, so the names must
    // survive the link. Optimized links (-O2 and up, including -Os/-Oz) minify
    // export names; linking emcc's exports library tells emcc that exports are
    // looked up by name at runtime, which turns that minification off (for
    // import names too). Its one function is only included when called.
    "-lexports.js",
    // Leave the glue unminified, so the source map of the bundled Worker
    // points at its real lines instead of one minified line.
    "--minify=0",
];

const PRE_JS: &str = include_str!("js/emscripten-pre.js");

pub const EMCC_CFLAGS: &[&str] = &["-fwasm-exceptions", "-sWASM_LEGACY_EXCEPTIONS=0"];

pub struct Toolchain {
    /// Directory containing `emcc`.
    pub emscripten_dir: PathBuf,
    pub em_config: PathBuf,
    /// `--pre-js` restoring the abort hook that `-sAUTO_INIT` drops.
    pub pre_js: PathBuf,
}

impl Toolchain {
    pub fn emcc(&self) -> PathBuf {
        self.emscripten_dir.join("emcc")
    }
}

/// Locate or install the toolchain.
///
/// `EMSCRIPTEN` selects a frontend checkout used as-is (never patched) and
/// `EMSDK` a backend (LLVM, Binaryen, Node) install; when only one is given
/// the other comes from the pinned emsdk under the cache directory.
pub fn provision() -> Result<Toolchain> {
    let env_frontend = env::var_os("EMSCRIPTEN").map(PathBuf::from);
    let env_emsdk = env::var_os("EMSDK").map(PathBuf::from);

    let emsdk = match env_emsdk {
        Some(dir) => {
            PBAR.info(&format!("{CONFIG}Using EMSDK: {}", dir.display()));
            if !dir.join("upstream/bin/clang").exists() {
                bail!(
                    "EMSDK={} has no installed backend at upstream/bin",
                    dir.display()
                );
            }
            dir
        }
        None => provision_emsdk(env_frontend.is_none())?,
    };

    let emscripten_dir = match env_frontend {
        Some(dir) => {
            PBAR.info(&format!("{CONFIG}Using EMSCRIPTEN: {}", dir.display()));
            if !dir.join("emcc").exists() {
                bail!("EMSCRIPTEN={} does not contain emcc", dir.display());
            }
            dir
        }
        None => emsdk.join("upstream/emscripten"),
    };

    let em_config = cache_root()?.join(format!("emscripten-{CUR_EMSCRIPTEN_VERSION}.config"));
    write_config(&em_config, &emsdk)?;

    // Named by content: the path is in RUSTFLAGS, so a change rebuilds.
    let pre_js = cache_root()?.join(format!(
        "emscripten-pre-{:016x}.js",
        fnv1a(PRE_JS.as_bytes())
    ));
    if fs::read_to_string(&pre_js).ok().as_deref() != Some(PRE_JS) {
        fs::write(&pre_js, PRE_JS)
            .with_context(|| format!("Failed to write {}", pre_js.display()))?;
    }

    Ok(Toolchain {
        emscripten_dir,
        em_config,
        pre_js,
    })
}

/// Install the pinned Emscripten build into the cache, patching its frontend when
/// it is the one that will be used.
fn provision_emsdk(patch_frontend: bool) -> Result<PathBuf> {
    let dir = cache_root()?.join(format!("emsdk-{CUR_EMSCRIPTEN_VERSION}"));
    let frontend = dir.join("upstream/emscripten");
    let stamp = frontend.join(STAMP);
    let expected_stamp = stamp_contents();

    let installed = dir.join("upstream/bin/clang").exists() && frontend.join("emcc").exists();
    let stamp_ok = fs::read_to_string(&stamp).ok().as_deref() == Some(&expected_stamp);
    if installed && (stamp_ok || !patch_frontend) {
        return Ok(dir);
    }

    let python = which::which("python3")
        .or_else(|_| which::which("python"))
        .map_err(|_| anyhow!("python3 is required to install the Emscripten SDK"))?;

    if dir.exists() {
        // A stale or unstamped install cannot be patched incrementally.
        fs::remove_dir_all(&dir).with_context(|| format!("Failed to remove {}", dir.display()))?;
    }
    fs::create_dir_all(&dir)?;

    PBAR.info(&format!(
        "{DOWN_ARROW}Downloading Emscripten SDK {CUR_EMSDK_VERSION}..."
    ));
    download(
        &format!(
            "https://github.com/emscripten-core/emsdk/archive/refs/tags/{CUR_EMSDK_VERSION}.tar.gz"
        ),
        &dir,
    )?;

    PBAR.info(&format!(
        "{DOWN_ARROW}Installing Emscripten {CUR_EMSCRIPTEN_VERSION} (LLVM, Binaryen, Node)..."
    ));
    let mut cmd = Command::new(&python);
    cmd.arg(dir.join("emsdk.py"))
        .arg("install")
        .arg(CUR_EMSCRIPTEN_VERSION)
        .current_dir(&dir);
    crate::build::utils::run(cmd, "emsdk install")?;

    if patch_frontend {
        for (name, contents) in PATCHES {
            PBAR.info(&format!("{CONFIG}Applying {name}"));
            apply_patch(&frontend, contents).with_context(|| format!("Applying {name}"))?;
        }
        // The release ships a populated sysroot; drop its stamp so emcc
        // reinstalls the system headers the patches add.
        let _ = fs::remove_file(frontend.join("cache/sysroot_install.stamp"));
        fs::write(&stamp, expected_stamp)?;
    }
    Ok(dir)
}

fn stamp_contents() -> String {
    PATCHES
        .iter()
        .map(|(name, contents)| format!("{name} {:016x}\n", fnv1a(contents.as_bytes())))
        .collect()
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |hash, b| {
        (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    })
}

/// Apply a multi-file `git diff` to `root`. Every hunk must apply exactly.
pub fn apply_patch(root: &Path, patch: &str) -> Result<()> {
    let mut applied = 0;
    for chunk in patch.split("\ndiff --git ").skip(1) {
        let Some(start) = chunk.find("\n--- ") else {
            continue;
        };
        // Splitting consumed the chunk's trailing newline; diffy otherwise
        // treats the final context line as lacking one.
        let text = format!("{}\n", &chunk[start + 1..]);
        let file_patch =
            diffy::Patch::from_str(&text).map_err(|e| anyhow!("Invalid patch: {e}"))?;
        let target = file_patch
            .modified()
            .and_then(|p| p.strip_prefix("b/"))
            .ok_or_else(|| anyhow!("Patch chunk without a b/ target path"))?;
        let path = root.join(target);
        let original = if file_patch.original() == Some("/dev/null") {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            String::new()
        } else {
            fs::read_to_string(&path)
                .with_context(|| format!("Failed to read {}", path.display()))?
        };
        let patched = diffy::apply(&original, &file_patch)
            .map_err(|e| anyhow!("Failed to apply patch to {target}: {e}"))?;
        fs::write(&path, patched).with_context(|| format!("Failed to write {}", path.display()))?;
        applied += 1;
    }
    if applied == 0 {
        bail!("Patch contains no file diffs");
    }
    Ok(())
}

fn write_config(path: &Path, emsdk: &Path) -> Result<()> {
    let node = emsdk_node(emsdk)
        .or_else(|| which::which("node").ok())
        .ok_or_else(|| anyhow!("node is required by emcc and was not found"))?;
    let contents = format!(
        "LLVM_ROOT = {:?}\nBINARYEN_ROOT = {:?}\nNODE_JS = {:?}\n",
        emsdk.join("upstream/bin"),
        emsdk.join("upstream"),
        node
    );
    if fs::read_to_string(path).ok().as_deref() != Some(&contents) {
        fs::write(path, contents).with_context(|| format!("Failed to write {}", path.display()))?;
    }
    Ok(())
}

/// The bundle's entry module, which re-exports the Worker from emcc's glue
/// (`index_bg.js`) by name.
///
/// The glue exports the Worker's handlers as `_default` and its classes and
/// functions under their own names. Beside them it exports the Wasm module's
/// exports, which emcc names with a leading underscore, among them the
/// `__instance_signal` and `__instance_terminated` globals as numbers (the
/// runtime reads those from the instance, not the module). workerd treats
/// every export of the main module as a handler or class and refuses to start
/// on anything else, so the entry leaves out every name starting with `_`.
pub fn entry_module(glue: &str) -> String {
    let mut names: Vec<&str> = glue_exports(glue)
        .filter(|name| !name.starts_with('_'))
        .collect();
    names.sort_unstable();
    names.dedup();
    if glue_exports(glue).any(|name| name == "_default") {
        names.insert(0, "_default as default");
    }
    format!(
        "// The entry of the emscripten bundle. emcc's module initializes itself on\n\
         // import and exports the handlers as `_default`, beside the classes.\n\
         export {{ {} }} from \"./index_bg.js\";\n",
        names.join(", ")
    )
}

/// The names a module exports through `export` declarations and
/// `export { ... }` lists, whether one declaration per line or minified.
fn glue_exports(js: &str) -> impl Iterator<Item = &str> {
    js.match_indices("export")
        .filter(move |(i, _)| {
            js[..*i]
                .chars()
                .next_back()
                .is_none_or(|c| c.is_whitespace() || c == ';' || c == '}')
        })
        .flat_map(move |(i, _)| exported_names(js[i + "export".len()..].trim_start()))
}

/// The names one `export` exports, given the text after the keyword.
fn exported_names(rest: &str) -> Vec<&str> {
    const DECLARATIONS: &[&str] = &[
        "var ",
        "let ",
        "const ",
        "class ",
        "function* ",
        "function ",
    ];
    if let Some(list) = rest.strip_prefix('{') {
        let list = list.split('}').next().unwrap_or_default();
        return list
            .split(',')
            .filter_map(|item| item.split(" as ").last())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .collect();
    }
    let rest = rest.strip_prefix("async ").unwrap_or(rest);
    let Some(decl) = DECLARATIONS.iter().find_map(|kw| rest.strip_prefix(kw)) else {
        return Vec::new();
    };
    let decl = decl.trim_start();
    let end = decl
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .unwrap_or(decl.len());
    if end == 0 {
        Vec::new()
    } else {
        vec![&decl[..end]]
    }
}

fn emsdk_node(emsdk: &Path) -> Option<PathBuf> {
    fs::read_dir(emsdk.join("node"))
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path().join("bin/node"))
        .find(|p| p.exists())
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn entry_module_exports_only_the_worker() {
        // Shaped like emcc's glue for a Worker with a Durable Object.
        let glue = "var wasmExports;\n\
                    \x20 export var Counter = class Counter {\n\
                    \x20 export var _default = {\n\
                    export function greet(name) {\n\
                    export async function later() {\n\
                    export { renamed_impl as Renamed };\n\
                    // nothing to export here\n\
                    export { _emscripten_stack_get_base, ___instance_signal, ___instance_terminated };\n";
        assert_eq!(
            entry_module(glue).lines().last().unwrap(),
            "export { _default as default, Counter, Renamed, greet, later } from \"./index_bg.js\";"
        );
    }

    #[test]
    fn entry_module_reads_minified_glue() {
        let glue = "var a=1;export var Counter=class Counter{};export var _default={};\
                    export{_emscripten_stack_get_base,___instance_signal};";
        assert_eq!(
            entry_module(glue).lines().last().unwrap(),
            "export { _default as default, Counter } from \"./index_bg.js\";"
        );
    }

    #[test]
    fn embedded_patches_parse() {
        for (name, contents) in PATCHES {
            let files = contents.matches("\ndiff --git ").count();
            assert!(files > 0, "{name} has no file diffs");
            for chunk in contents.split("\ndiff --git ").skip(1) {
                let start = chunk.find("\n--- ").unwrap();
                diffy::Patch::from_str(&format!("{}\n", &chunk[start + 1..]))
                    .unwrap_or_else(|e| panic!("{name}: {e}"));
            }
        }
    }

    #[test]
    fn apply_patch_multi_file() {
        let dir = std::env::temp_dir().join(format!("wb-patch-{}", std::process::id()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        fs::write(dir.join("sub/b.txt"), "x\ny\n").unwrap();
        let patch = "Subject: test\n\n---\n\
diff --git a/a.txt b/a.txt\nindex 1..2 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n\
diff --git a/sub/b.txt b/sub/b.txt\n--- a/sub/b.txt\n+++ b/sub/b.txt\n@@ -1,2 +1,2 @@\n x\n-y\n+z\n";
        apply_patch(&dir, patch).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("a.txt")).unwrap(),
            "one\n2\nthree\n"
        );
        assert_eq!(fs::read_to_string(dir.join("sub/b.txt")).unwrap(), "x\nz\n");
        assert!(apply_patch(&dir, patch).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

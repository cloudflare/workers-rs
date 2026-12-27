use crate::binary::{GetBinary, WasmOpt};
use crate::emoji;
use crate::emscripten;
use crate::hints;
use crate::lockfile::{DepCheckError, Lockfile};
use crate::source_map;
use crate::versions::{
    CUR_WORKER_VERSION, LATEST_WASM_BINDGEN_VERSION, MIN_EMSCRIPTEN_DEBUG_WASM_BINDGEN_VERSION,
    MIN_SOURCE_MAP_WASM_BINDGEN_VERSION, MIN_WASM_BINDGEN_LIB_VERSION, MIN_WORKER_LIB_VERSION,
};
use cargo_metadata::ArtifactDebuginfo;

mod manifest;
mod progressbar;
mod target;
pub(crate) mod utils;

use console::style;
use progressbar::ProgressOutput;

/// The global progress bar and user-facing message output.
pub(crate) static PBAR: ProgressOutput = ProgressOutput::new();

use anyhow::{anyhow, bail, Context, Error, Result};
use clap::Args;
use log::info;
use manifest::{CargoWasmPackProfile, CrateData};
use path_clean::PathClean;
use std::fmt;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::str::FromStr;
use std::time::Instant;
use utils::{create_pkg_dir, get_crate_path};

/// Everything required to configure and run the `worker build` command.
#[allow(missing_docs)]
pub struct Build {
    pub crate_path: PathBuf,
    pub crate_data: manifest::CrateData,
    pub scope: Option<String>,
    pub disable_dts: bool,
    pub target: Target,
    pub no_opt: bool,
    pub profile: BuildProfile,
    pub out_dir: PathBuf,
    pub out_name: Option<String>,
    pub bindgen: Option<PathBuf>,
    pub bindgen_override: bool,
    pub extra_args: Vec<String>,
    pub extra_options: Vec<String>,
    pub wasm_bindgen_version: Option<String>,
    pub panic_unwind: bool,
    pub emscripten: bool,
    pub bin: Option<String>,
    pub emscripten_toolchain: Option<emscripten::Toolchain>,
    /// The build writes a source map.
    pub source_map: bool,
    /// The source map also lists each function's variables.
    pub source_map_variables: bool,
    /// The debug level Cargo resolved for the unit linked into the Wasm
    /// module, the cdylib or the `--emscripten` bin, read for builds with a
    /// source map and for `--emscripten` builds with compilation hints.
    pub debuginfo: Option<ArtifactDebuginfo>,
    /// The build adds compilation hints to the module.
    pub compile_hints: bool,
    /// wasm-opt or emcc kept the name and DWARF sections only for
    /// compilation hints, which drop them once they're resolved.
    pub debug_info_for_hints_only: bool,
    /// How far the compilation hints moved the code of the module, which its
    /// source map's offsets follow.
    pub code_shift: i64,
}

/// Whether a module built with a source map drops its name section: only
/// without debug info, and not for `--profiling`, whose local profiles need
/// the names.
fn strip_names(profile: &BuildProfile, debuginfo: Option<&ArtifactDebuginfo>) -> bool {
    debuginfo == Some(&ArtifactDebuginfo::None) && !matches!(profile, BuildProfile::Profiling)
}

/// What sort of output we're going to be generating and flags we're invoking
/// `wasm-bindgen` with.
#[derive(Clone, Copy, Debug, Default)]
pub enum Target {
    /// Default output mode or `--target bundler`, indicates output will be
    /// used with a bundle in a later step.
    #[default]
    Bundler,
    /// Correspond to `--target module` where the output uses ES module syntax
    /// with source phase imports for WebAssembly modules.
    Module,
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let s = match self {
            Target::Bundler => "bundler",
            Target::Module => "module",
        };
        write!(f, "{s}")
    }
}

impl FromStr for Target {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        match s {
            "bundler" | "browser" => Ok(Target::Bundler),
            "module" => Ok(Target::Module),
            _ => bail!("Unknown target: {s}"),
        }
    }
}

/// The build profile controls whether optimizations, debug info, and assertions
/// are enabled or disabled.
#[derive(Clone, Debug)]
pub enum BuildProfile {
    /// Enable assertions and debug info. Disable optimizations.
    Dev,
    /// Enable optimizations. Disable assertions and debug info.
    Release,
    /// Enable optimizations and debug info. Disable assertions.
    Profiling,
    /// User-defined profile with --profile flag
    Custom(String),
}

/// Mutually exclusive build profile flags.
#[derive(Debug, Args, Default)]
#[group(required = false, multiple = false)]
pub struct ProfileOptions {
    #[clap(long = "dev", alias = "debug")]
    /// Create a development build. Enable debug info, and disable
    /// optimizations.
    pub dev: bool,

    #[clap(long = "release")]
    /// Create a release build. Enable optimizations and disable debug info.
    pub release: bool,

    #[clap(long = "profiling")]
    /// Create a profiling build. Enable optimizations and debug info.
    pub profiling: bool,

    #[clap(long = "profile")]
    /// User-defined profile with --profile flag.
    pub profile: Option<String>,
}

/// Everything required to configure and run the `worker build` command.
#[derive(Debug, Args, Default)]
#[command(allow_hyphen_values = true, trailing_var_arg = true)]
pub struct BuildOptions {
    /// The path to the Rust crate. If not set, searches up the path from the current directory.
    #[clap()]
    pub path: Option<PathBuf>,

    /// The npm scope to use in package.json, if any.
    #[clap(long = "scope", short = 's')]
    pub scope: Option<String>,

    #[clap(long = "no-typescript", hide = true)]
    /// By default a *.d.ts file is generated for the generated JS file, but
    /// this flag will disable generating this TypeScript file.
    pub disable_dts: bool,

    #[clap(long = "target", short = 't', default_value = "bundler", hide = true)]
    /// Sets the target environment. [possible values: bundler, nodejs, web, no-modules, deno, module]
    pub target: Target,

    #[command(flatten)]
    pub profile: ProfileOptions,

    #[clap(long = "out-dir", short = 'd', default_value = "build")]
    /// Sets the output directory with a relative path.
    pub out_dir: String,

    #[clap(long = "out-name", hide = true)]
    /// Sets the output file names. Defaults to package name.
    pub out_name: Option<String>,

    #[clap(long = "no-opt", alias = "no-optimization")]
    /// Option to skip optimization with wasm-opt
    pub no_opt: bool,

    /// List of extra options to pass to `cargo build`
    pub extra_options: Vec<String>,

    #[clap(long, hide = true)]
    /// Deprecated, has no effect
    pub no_panic_recovery: bool,

    #[clap(long = "panic-unwind")]
    /// Enable panic=unwind support. This uses nightly Rust and rebuilds std
    /// with panic=unwind, allowing panics to be caught and converted to
    /// JavaScript errors instead of aborting the Worker.
    pub panic_unwind: bool,

    #[clap(long = "emscripten")]
    /// Build for wasm32-unknown-emscripten. Links a bin target through emcc,
    /// which runs wasm-bindgen post-link, on a worker-build provisioned
    /// Emscripten toolchain.
    pub emscripten: bool,

    #[clap(long = "bin", requires = "emscripten")]
    /// The bin target to link for --emscripten when the package has several.
    pub bin: Option<String>,

    #[clap(long = "no-compile-hints")]
    /// Don't ask V8 to compile the functions first requests run while the
    /// module loads.
    pub no_compile_hints: bool,
}

type BuildStep = fn(&mut Build) -> Result<()>;

impl Build {
    /// Construct a build command from the given options.
    pub fn try_from_opts(mut build_opts: BuildOptions) -> Result<Self> {
        if let Some(path) = &build_opts.path {
            if path.to_string_lossy().starts_with("--") {
                let path = build_opts.path.take().unwrap();
                build_opts
                    .extra_options
                    .insert(0, path.to_string_lossy().into_owned());
            }
        }
        let crate_path = get_crate_path(build_opts.path)?;
        let manifest_path = crate_path.join("Cargo.toml");
        if !manifest_path.is_file() {
            bail!(
                "Cannot build project {}:\n\
                 worker-build must be run from a Rust crate directory containing Cargo.toml.\n\
                 \n\
                 Try:\n\
                   cd <your-crate> && worker-build\n\
                 Or:\n\
                   worker-build --path <crate-directory>",
                crate_path.display()
            )
        }
        let crate_data = manifest::CrateData::new(&crate_path, build_opts.out_name.clone())?;
        let out_dir = crate_path.join(PathBuf::from(build_opts.out_dir)).clean();

        let profile = if build_opts.profile.dev {
            BuildProfile::Dev
        } else if build_opts.profile.profiling {
            BuildProfile::Profiling
        } else if let Some(name) = build_opts.profile.profile {
            BuildProfile::Custom(name)
        } else {
            BuildProfile::Release
        };

        Ok(Build {
            crate_path,
            crate_data,
            scope: build_opts.scope,
            disable_dts: build_opts.disable_dts,
            target: build_opts.target,
            no_opt: build_opts.no_opt,
            profile,
            out_dir,
            out_name: build_opts.out_name,
            bindgen: None,
            bindgen_override: false,
            extra_args: Vec::new(),
            extra_options: build_opts.extra_options,
            wasm_bindgen_version: None,
            panic_unwind: build_opts.panic_unwind,
            emscripten: build_opts.emscripten,
            bin: build_opts.bin,
            emscripten_toolchain: None,
            source_map: false,
            source_map_variables: false,
            debuginfo: None,
            compile_hints: !build_opts.no_compile_hints,
            debug_info_for_hints_only: false,
            code_shift: 0,
        })
    }

    /// Prepare this `Build` command.
    pub fn init(&mut self) -> Result<()> {
        if self.emscripten && self.panic_unwind {
            bail!("--panic-unwind is not supported with --emscripten");
        }
        let process_steps = Build::get_preprocess_steps(self.emscripten);
        for (_, process_step) in process_steps {
            process_step(self)?;
        }
        Ok(())
    }

    /// Execute this `Build` command.
    pub fn run(&mut self) -> Result<()> {
        let process_steps = Build::get_process_steps(self.no_opt, self.emscripten);

        let started = Instant::now();

        for (_, process_step) in process_steps {
            process_step(self)?;
        }

        let duration = utils::elapsed(started.elapsed());
        info!("Done in {duration}.");
        info!(
            "Your wasm pkg is ready to publish at {}.",
            self.out_dir.display()
        );

        PBAR.info(&format!("{}Done in {duration}", emoji::SPARKLE));

        PBAR.info(&format!(
            "{} Your wasm pkg is ready to publish at {}.",
            emoji::PACKAGE,
            self.out_dir.display()
        ));
        Ok(())
    }

    #[allow(clippy::vec_init_then_push)]
    fn get_preprocess_steps(emscripten: bool) -> Vec<(&'static str, BuildStep)> {
        macro_rules! steps {
            ($($name:ident),+) => {
                {
                let mut steps: Vec<(&'static str, BuildStep)> = Vec::new();
                    $(steps.push((stringify!($name), Build::$name));)*
                        steps
                    }
                };
            ($($name:ident,)*) => (steps![$($name),*])
        }
        let mut steps = steps![
            step_check_rustc_version,
            step_check_crate_config,
            step_check_for_wasm_target,
            step_check_nightly_prerequisites,
            step_check_lib_versions,
            step_install_wasm_bindgen,
        ];
        if emscripten {
            steps.extend(steps![step_provision_emscripten]);
        }
        steps
    }

    #[allow(clippy::vec_init_then_push)]
    fn get_process_steps(no_opt: bool, emscripten: bool) -> Vec<(&'static str, BuildStep)> {
        macro_rules! steps {
            ($($name:ident),+) => {
                {
                let mut steps: Vec<(&'static str, BuildStep)> = Vec::new();
                    $(steps.push((stringify!($name), Build::$name));)*
                        steps
                    }
                };
            ($($name:ident,)*) => (steps![$($name),*])
        }
        let mut steps = Vec::new();
        // emcc runs wasm-bindgen and wasm-opt itself during the link.
        if emscripten {
            steps.extend(steps![
                step_build_wasm,
                step_create_dir,
                step_collect_emscripten_output,
            ]);
        } else {
            steps.extend(steps![
                step_build_wasm,
                step_create_dir,
                step_run_wasm_bindgen,
            ]);
            if !no_opt {
                steps.extend(steps![step_run_wasm_opt]);
            }
            // After the last rewrite of the module, which would leave the
            // hints' function indices behind, and before the source map is
            // finished, as the hints move the code it addresses.
            steps.extend(steps![step_add_compilation_hints, step_finish_source_map]);
        }

        steps.extend(steps![step_create_json,]);
        steps
    }

    fn step_check_rustc_version(&mut self) -> Result<()> {
        info!("Checking rustc version...");
        let version = target::check_rustc_version()?;
        let msg = format!("rustc version is {version}.");
        info!("{msg}");
        Ok(())
    }

    fn step_check_crate_config(&mut self) -> Result<()> {
        info!("Checking crate configuration...");
        if self.emscripten {
            self.bin = Some(self.crate_data.resolve_bin_target(self.bin.as_deref())?);
        } else {
            self.crate_data.check_crate_config()?;
        }
        self.source_map = self
            .crate_data
            .configured_profile(self.profile.clone())
            .source_map();
        info!("Crate is correctly configured.");
        Ok(())
    }

    fn step_check_for_wasm_target(&mut self) -> Result<()> {
        info!("Checking for wasm-target...");
        target::check_for_wasm32_target(if self.emscripten {
            target::WASM32_EMSCRIPTEN
        } else {
            target::WASM32_UNKNOWN
        })?;
        info!("Checking for wasm-target was successful.");
        Ok(())
    }

    fn step_check_nightly_prerequisites(&mut self) -> Result<()> {
        if !self.panic_unwind {
            return Ok(());
        }
        info!("Checking nightly prerequisites for panic=unwind...");
        target::check_nightly_prerequisites()?;
        info!("Nightly prerequisites check was successful.");
        Ok(())
    }

    fn step_provision_emscripten(&mut self) -> Result<()> {
        PBAR.info(&format!(
            "{}Checking the Emscripten toolchain...",
            emoji::TARGET
        ));
        self.emscripten_toolchain = Some(emscripten::provision()?);
        Ok(())
    }

    fn step_build_wasm(&mut self) -> Result<()> {
        info!("Building wasm...");
        let emscripten =
            self.emscripten_toolchain
                .as_ref()
                .map(|toolchain| target::EmscriptenBuild {
                    toolchain,
                    bin: self.bin.as_deref().unwrap(),
                    tokio: self.crate_data.worker_tokio_feature(),
                    bindgen_dir: self.bindgen.as_ref().unwrap().parent().unwrap(),
                    source_map: self.source_map,
                    keep_names: self.compile_hints,
                });
        let lib = self.crate_data.crate_name();
        let debug = if self.source_map_variables {
            target::MapDebug::Full
        } else {
            target::MapDebug::Limited
        };
        // Compilation hints of an `--emscripten` build read the debug level
        // too, as it decides whether the module keeps its name section.
        let read_debug = self.source_map || (self.emscripten && self.compile_hints);
        let map_unit = read_debug.then(|| match self.bin.as_deref() {
            Some(bin) => target::MapUnit {
                platform: target::WASM32_EMSCRIPTEN,
                kind: "bin",
                name: bin,
                debug,
            },
            None => target::MapUnit {
                platform: target::WASM32_UNKNOWN,
                kind: "cdylib",
                name: &lib,
                debug,
            },
        });
        self.debuginfo = target::cargo_build_wasm(
            &self.crate_path,
            self.profile.clone(),
            &self.extra_options,
            self.panic_unwind,
            emscripten,
            map_unit,
            self.source_map,
        )?;
        // emcc kept the name section for the hints (`keep_names`), which
        // rustc's `-g0` would otherwise have it drop. With a source map, the
        // raised debug level keeps it, and `write_source_map` decides.
        // `-g`, `-Cdebuginfo` or a debug `-Clink-arg` in the rustflags keeps
        // it too, though the unit graph doesn't show them, as does a debug
        // flag in the user's `EMCC_CFLAGS`.
        if self.emscripten && self.compile_hints && !self.source_map {
            self.debug_info_for_hints_only = self.debuginfo == Some(ArtifactDebuginfo::None)
                && !target::rustflags_debuginfo(&self.crate_path)?
                && !target::emcc_cflags_debuginfo();
        }

        info!("wasm built at {:#?}.", self.target_out_dir());
        Ok(())
    }

    /// Cargo's output directory for the selected target and profile.
    fn target_out_dir(&self) -> PathBuf {
        let target_directory = {
            let mut iter = self.extra_options.iter();
            iter.find(|&it| it == "--target-dir")
                .and_then(|_| iter.next())
                .map(PathBuf::from)
                .unwrap_or_else(|| self.crate_data.target_directory().to_path_buf())
        };
        target_directory
            .join(if self.emscripten {
                target::WASM32_EMSCRIPTEN
            } else {
                target::WASM32_UNKNOWN
            })
            .join(profile_dir(&self.profile))
    }

    /// Copy emcc's `<bin>.js` and the wasm it imports into the output
    /// directory under the `index` names the rest of the pipeline expects.
    fn step_collect_emscripten_output(&mut self) -> Result<()> {
        let bin = self.bin.as_deref().unwrap();
        let out = self.target_out_dir();
        let js_path = out.join(format!("{bin}.js"));
        let js = std::fs::read_to_string(&js_path)
            .with_context(|| format!("Failed to read emcc output {}", js_path.display()))?;
        // `import source wasmModule from "./x.wasm";`, possibly minified.
        let wasm_name = js
            .split("import source ")
            .skip(1)
            .find_map(|rest| {
                let (_, spec) = rest.split_once("from")?;
                let spec = spec.trim_start();
                let quote = spec.chars().next().filter(|c| *c == '"' || *c == '\'')?;
                let spec = &spec[1..spec[1..].find(quote)? + 1];
                spec.strip_prefix("./").filter(|s| s.ends_with(".wasm"))
            })
            .ok_or_else(|| {
                anyhow!(
                    "emcc output {} has no `import source` of its wasm module",
                    js_path.display()
                )
            })?;
        let prefix = self.crate_data.name_prefix();
        let wasm_out = format!("{prefix}_bg.wasm");
        std::fs::copy(out.join(wasm_name), self.out_dir.join(&wasm_out))
            .with_context(|| format!("Failed to copy {wasm_name}"))?;
        std::fs::write(
            self.out_dir.join(format!("{prefix}.js")),
            js.replace(&format!("./{wasm_name}"), &format!("./{wasm_out}")),
        )?;
        // wasm-bindgen inline JS snippets are written beside the link output,
        // which cargo does not uplift alongside the js and wasm.
        if js.contains("./snippets/") {
            let snippets = snippets_dir(&out, &js).ok_or_else(|| {
                anyhow!(
                    "emcc output imports wasm-bindgen snippets but none were found under {}",
                    out.display()
                )
            })?;
            copy_dir(&snippets, &self.out_dir.join("snippets"))?;
        }
        self.step_add_compilation_hints()?;
        if self.source_map {
            self.collect_source_map(&out, wasm_name, &wasm_out)?;
        }
        Ok(())
    }

    /// Add compilation hints to the module, recording how far its code moved.
    fn step_add_compilation_hints(&mut self) -> Result<()> {
        if !self.compile_hints {
            return Ok(());
        }
        let shifts = hints::add_compilation_hints(&self.out_dir, self.debug_info_for_hints_only)?;
        self.code_shift = shifts
            .get(&self.out_dir.join(self.wasm_out()))
            .copied()
            .unwrap_or(0);
        Ok(())
    }

    /// Copy the source map emcc wrote beside the link output to
    /// `<wasm_out>.map`, as `write_source_map` does.
    fn collect_source_map(&self, out: &Path, wasm_name: &str, wasm_out: &str) -> Result<()> {
        let wasm = std::fs::read(out.join(wasm_name))?;
        let map_path = source_map::find_link_map(link_output_dirs(out), wasm_name, &wasm)
            .ok_or_else(|| {
                anyhow!(
                    "emcc wrote no source map for {wasm_name} under {}",
                    out.display()
                )
            })?;
        self.write_source_map(&map_path, map_path.parent().unwrap(), wasm_out)
    }

    /// Write the map at `map_path`, whose relative sources are relative to
    /// `sources_dir`, to `<wasm_out>.map` in the output directory, and point
    /// `wasm_out`'s `sourceMappingURL` at it. The map gets the module's
    /// function names, which stay in `wasm_out` unless `strip_names`, and for
    /// a dev build, its sources' text.
    fn write_source_map(&self, map_path: &Path, sources_dir: &Path, wasm_out: &str) -> Result<()> {
        let roots = source_map::SourceRoots {
            crate_dir: self.crate_path.clone(),
            workspace_root: self.crate_data.workspace_root().to_path_buf(),
            cargo_home: source_map::cargo_home(),
            rust_src: source_map::rust_src(&self.crate_path, self.panic_unwind),
        };
        // Dev maps embed the sources' text, so that a debugger shows them
        // where it can't read them.
        let texts = matches!(self.profile, BuildProfile::Dev);
        let map = source_map::relocate_map(
            &std::fs::read_to_string(map_path)
                .with_context(|| format!("Failed to read {}", map_path.display()))?,
            sources_dir,
            &roots,
            wasm_out,
            texts,
        )
        .with_context(|| format!("Invalid source map {}", map_path.display()))?;
        if !map.has_crate_sources {
            // worker-build raises the debug level itself, so this means it
            // couldn't read the profile, or something overrode the level.
            PBAR.warn(&format!(
                "The source map has no locations in {}, which was compiled without DWARF line \
                 tables. Set `debug = \"limited\"` in the Cargo profile so stack traces \
                 map to your code, and check that no per-package profile, `--config` or \
                 `-Cdebuginfo` in `RUSTFLAGS` turns them off.",
                self.crate_path.display()
            ));
        }
        let json = source_map::shift_offsets(&map.json, self.code_shift)
            .with_context(|| format!("Invalid source map {}", map_path.display()))?;
        let map_out = format!("{wasm_out}.map");
        let wasm_out = self.out_dir.join(wasm_out);
        let updated = source_map::set_source_mapping_url(&std::fs::read(&wasm_out)?, &map_out)?;
        let strip = strip_names(&self.profile, self.debuginfo.as_ref());
        let (json, updated) = match source_map::move_function_names(&json, &updated, strip) {
            Ok(moved) => moved,
            Err(e) => {
                PBAR.warn(&format!(
                    "The module keeps its name section, as its function names could not be \
                     added to the source map: {e:#}"
                ));
                (json, updated)
            }
        };
        std::fs::write(self.out_dir.join(&map_out), json)?;
        std::fs::write(&wasm_out, updated)
            .with_context(|| format!("Failed to write {}", wasm_out.display()))?;
        Ok(())
    }

    /// The module wasm-bindgen writes, `<name>_bg.wasm`.
    fn wasm_out(&self) -> String {
        format!("{}_bg.wasm", self.crate_data.name_prefix())
    }

    /// Whether wasm-bindgen wrote a source map that names any source. If it
    /// didn't, warns and leaves the map and the module's `sourceMappingURL`
    /// out.
    fn check_source_map(&self) -> Result<bool> {
        let wasm_out = self.wasm_out();
        let wasm = self.out_dir.join(&wasm_out);
        let map = wasm.with_extension("wasm.map");
        if map.is_file() && has_map_sources(&map)? {
            return Ok(true);
        }
        PBAR.warn(&format!(
            "{wasm_out} has no DWARF line tables, so the build has no source map. Set \
             `debug = \"limited\"` in the Cargo profile, and check that no per-package \
             profile, `--config` or `-Cdebuginfo` in `RUSTFLAGS` turns them off."
        ));
        remove_source_map(&wasm)?;
        Ok(false)
    }

    /// Finish the map wasm-bindgen wrote, and wasm-opt updated if it ran, as
    /// for `--emscripten`.
    fn step_finish_source_map(&mut self) -> Result<()> {
        let wasm_out = self.wasm_out();
        let map_path = self.out_dir.join(format!("{wasm_out}.map"));
        if !self.source_map || !map_path.is_file() {
            return Ok(());
        }
        // Relative DWARF sources, e.g. from `--remap-path-prefix`, are
        // relative to the directory rustc ran in, which Cargo sets to the
        // workspace root.
        let rustc_dir = self.crate_data.workspace_root().to_path_buf();
        self.write_source_map(&map_path, &rustc_dir, &wasm_out)
    }

    fn step_create_dir(&mut self) -> Result<()> {
        info!("Creating a pkg directory...");
        create_pkg_dir(&self.out_dir)?;
        info!("Created a pkg directory at {:#?}.", self.crate_path);
        Ok(())
    }

    fn step_create_json(&mut self) -> Result<()> {
        self.crate_data
            .write_package_json(&self.out_dir, &self.scope, self.disable_dts)?;
        info!(
            "Wrote a package.json at {:#?}.",
            self.out_dir.join("package.json")
        );
        Ok(())
    }

    fn step_check_lib_versions(&mut self) -> Result<()> {
        let lockfile = Lockfile::new(&self.crate_data.data)?;

        lockfile.require_lib("worker", &MIN_WORKER_LIB_VERSION, &CUR_WORKER_VERSION).map_err(|err| match err {
            DepCheckError::VersionError(msg, Some(version)) => {
                anyhow!(
                    "{msg}\n\nEither upgrade to worker@{}, or use an older worker-build toolchain (e.g. by updating wrangler.toml to use `{}`).",
                    *MIN_WORKER_LIB_VERSION,
                    style(format!("cargo install worker-build@^{}",
                    // Prior to worker@0.6 toolchain was 0.1 with no lock
                    if version.major == 0 && version.minor <= 6 {
                        "0.1".to_string()
                    // 0.x semver lock
                    } else if version.major == 0 {
                        format!("{}.{}", version.major, version.minor)
                    // N.x semver lock
                    } else {
                        version.major.to_string()
                    })).bold()
                )
            },
            DepCheckError::VersionError(msg, None) => anyhow!(msg),
            DepCheckError::Error(err) => err,
        })?;

        self.wasm_bindgen_version = Some(
            lockfile
                .require_lib(
                    "wasm-bindgen",
                    &MIN_WASM_BINDGEN_LIB_VERSION,
                    &LATEST_WASM_BINDGEN_VERSION,
                )
                .map_err(|err| match err {
                    DepCheckError::VersionError(msg, _) => anyhow!(msg),
                    DepCheckError::Error(err) => anyhow!(err),
                })?
                .to_string(),
        );
        Ok(())
    }

    fn step_install_wasm_bindgen(&mut self) -> Result<()> {
        info!("Installing wasm-bindgen-cli...");
        use crate::binary::{GetBinary, WasmBindgen};
        let version = self.wasm_bindgen_version.as_ref().unwrap();
        let (bindgen, bindgen_override) = WasmBindgen(version).get_binary(None)?;
        // emcc runs wasm-bindgen with --keep-debug; before #5328 its DWARF
        // output fails binaryen's exnref translation. Debug builds and source
        // maps both carry DWARF through that step.
        let min = &*MIN_EMSCRIPTEN_DEBUG_WASM_BINDGEN_VERSION;
        if self.emscripten
            && !bindgen_override
            && (!matches!(self.profile, BuildProfile::Release) || self.source_map)
            && semver::Version::parse(version)? < *min
        {
            bail!(
                "--emscripten builds with debug info or `source-map` need wasm-bindgen {min} or \
                 later (wasm-bindgen/wasm-bindgen#5328), but this crate uses {version}. Update its \
                 wasm-bindgen dependency, or set WASM_BINDGEN_BIN to a newer wasm-bindgen CLI."
            );
        }
        // Without emcc, wasm-bindgen builds the map with `--source-map`. This
        // runs before the build, so without it the build is as without
        // `source-map`.
        if !self.emscripten && self.source_map && !has_source_map_flag(version, bindgen_override)? {
            PBAR.warn(&format!(
                "`source-map` needs wasm-bindgen {} or later, but this crate uses {version}, so \
                 the build has no source map. Update the crate's wasm-bindgen dependency, or set \
                 WASM_BINDGEN_BIN to a wasm-bindgen CLI with `--source-map`.",
                *MIN_SOURCE_MAP_WASM_BINDGEN_VERSION
            ));
            self.source_map = false;
        }
        // wasm-bindgen's `--source-map-variables` lists each function's
        // variables in the map, so Chrome DevTools shows them in the Scope
        // pane. It ships with `--source-map`, in 0.2.131.
        if self.wants_source_map_variables() {
            match self.source_map_variables_dropped() {
                Some(reason) => PBAR.warn(&format!(
                    "`source-map-variables = true` has no effect {reason}"
                )),
                None => self.source_map_variables = self.source_map,
            }
        }
        self.bindgen = Some(bindgen);
        self.bindgen_override = bindgen_override;
        info!("Installing wasm-bindgen-cli was successful.");
        Ok(())
    }

    fn step_run_wasm_bindgen(&mut self) -> Result<()> {
        info!("Building the wasm bindings...");
        wasm_bindgen_build(
            &self.crate_data,
            self.bindgen.as_ref().unwrap(),
            &self.out_dir,
            &self.out_name,
            self.disable_dts,
            self.target,
            self.profile.clone(),
            self.source_map,
            self.source_map_variables,
            &self.extra_args,
            &self.extra_options,
        )?;
        if self.source_map {
            self.source_map = self.check_source_map()?;
        }
        info!("wasm bindings were built at {:#?}.", self.out_dir);
        Ok(())
    }

    /// Whether wasm-opt runs on the module: not with `--no-opt`, nor for a
    /// profile without `wasm-opt`, such as the default dev profile.
    fn runs_wasm_opt(&self) -> bool {
        !self.no_opt
            && self
                .crate_data
                .configured_profile(self.profile.clone())
                .wasm_opt_args()
                .is_some()
    }

    /// The profile's `source-map-variables`: list each function's variables
    /// in the map, which only full DWARF describes.
    fn wants_source_map_variables(&self) -> bool {
        self.crate_data
            .configured_profile(self.profile.clone())
            .source_map_variables()
    }

    /// Why a build that asks for `source-map-variables` can't list them, to
    /// end the warning that it has no effect.
    fn source_map_variables_dropped(&self) -> Option<&'static str> {
        let profile = self.crate_data.configured_profile(self.profile.clone());
        if !profile.source_map() {
            Some("without `source-map = true`.")
        } else if self.emscripten {
            Some("on `--emscripten` builds, whose source map emcc writes.")
        } else if self.runs_wasm_opt() {
            Some(
                "when wasm-opt runs, as it drops the variables. Build with `--no-opt`, or set \
                 `wasm-opt = false` in the profile.",
            )
        } else {
            None
        }
    }

    fn step_run_wasm_opt(&mut self) -> Result<()> {
        let args = match self
            .crate_data
            .configured_profile(self.profile.clone())
            .wasm_opt_args()
        {
            Some(args) => wasm_opt_args(args),
            None => return Ok(()),
        };
        let mut args = args;
        if self.compile_hints {
            let dwarf = self
                .crate_data
                .configured_profile(self.profile.clone())
                .wasm_bindgen_dwarf_debug_info();
            match hints_wasm_opt_args(&mut args, dwarf, self.source_map) {
                HintsWasmOpt::Unchanged => {}
                HintsWasmOpt::NoHints => {
                    info!(
                        "Leaving out compilation hints: the module has DWARF or a source map, \
                         and wasm-opt runs without -g."
                    );
                    self.compile_hints = false;
                }
                HintsWasmOpt::NamesForHints => self.debug_info_for_hints_only = true,
            }
        }
        info!("executing wasm-opt with {args:?}");
        WasmOpt
            .get_binary(None)
            .and_then(|(wasm_opt, _)| {
                wasm_opt_run(&wasm_opt, &self.out_dir, &args, self.source_map)
            })
            .map_err(|e| {
                anyhow!(
                    "{e}\nTo disable `wasm-opt`, add `wasm-opt = false` to your package metadata in your `Cargo.toml`."
                )
            })
    }
}

/// What compilation hints need from the wasm-opt args.
#[derive(Debug, PartialEq)]
enum HintsWasmOpt {
    /// The args keep the names already (`-g`).
    Unchanged,
    /// The build gets no hints, so that wasm-opt runs with the args as given.
    NoHints,
    /// `--debuginfo` was added to keep the names, which the build drops once
    /// the hints are resolved.
    NamesForHints,
}

/// Fit the wasm-opt args of a build with compilation hints to them. Without
/// `-g`, wasm-opt keeps a module's DWARF and optimizes less around it with
/// `--debuginfo`, and drops a source map's sources so that `wasm_opt_run`
/// removes the map, as the args ask; those builds get no hints.
fn hints_wasm_opt_args(args: &mut Vec<String>, dwarf: bool, source_map: bool) -> HintsWasmOpt {
    if args.iter().any(|a| a == "-g" || a == "--debuginfo") {
        HintsWasmOpt::Unchanged
    } else if dwarf || source_map {
        HintsWasmOpt::NoHints
    } else {
        args.push("--debuginfo".into());
        HintsWasmOpt::NamesForHints
    }
}

/// The directories cargo may have linked a bin into, where emcc also writes
/// files cargo does not uplift. Older cargo links into `deps/`; newer cargo
/// links bins into `build/<crate>/<hash>/out/`.
fn link_output_dirs(profile_dir: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![profile_dir.join("deps")];
    if let Ok(crates) = std::fs::read_dir(profile_dir.join("build")) {
        for krate in crates.flatten() {
            if let Ok(hashes) = std::fs::read_dir(krate.path()) {
                candidates.extend(hashes.flatten().map(|h| h.path().join("out")));
            }
        }
    }
    candidates
}

/// The `snippets` directory wasm-bindgen wrote beside cargo's link output.
/// The js names the snippet directories it imports, so the candidate holding
/// every one of them is the right one.
fn snippets_dir(profile_dir: &Path, js: &str) -> Option<PathBuf> {
    let wanted: Vec<&str> = js
        .split("./snippets/")
        .skip(1)
        .filter_map(|rest| rest.split('/').next())
        .collect();
    if wanted.is_empty() {
        return None;
    }
    link_output_dirs(profile_dir)
        .into_iter()
        .map(|dir| dir.join("snippets"))
        .find(|dir| wanted.iter().all(|w| dir.join(w).is_dir()))
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Cargo's output directory name for a profile.
fn profile_dir(profile: &BuildProfile) -> &str {
    match profile {
        BuildProfile::Release | BuildProfile::Profiling => "release",
        BuildProfile::Dev => "debug",
        BuildProfile::Custom(name) => name,
    }
}

/// Run the `wasm-bindgen` CLI to generate bindings for the current crate's
/// `.wasm`.
#[allow(clippy::too_many_arguments)]
pub fn wasm_bindgen_build(
    data: &CrateData,
    bindgen_path: &Path,
    out_dir: &Path,
    out_name: &Option<String>,
    disable_dts: bool,
    target: Target,
    profile: BuildProfile,
    source_map: bool,
    source_map_variables: bool,
    extra_args: &[String],
    extra_options: &[String],
) -> Result<()> {
    let profile_name = profile_dir(&profile);

    let out_dir = out_dir.to_str().unwrap();

    let target_directory = {
        let mut has_target_dir_iter = extra_options.iter();
        has_target_dir_iter
            .find(|&it| it == "--target-dir")
            .and_then(|_| has_target_dir_iter.next())
            .map(Path::new)
            .unwrap_or(data.target_directory())
    };

    let wasm_path = target_directory
        .join("wasm32-unknown-unknown")
        .join(profile_name)
        .join(data.crate_name())
        .with_extension("wasm");

    let dts_arg = if disable_dts {
        "--no-typescript"
    } else {
        "--typescript"
    };

    let mut cmd = Command::new(bindgen_path);
    cmd.arg(&wasm_path)
        .arg("--out-dir")
        .arg(out_dir)
        .arg(dts_arg);

    cmd.arg("--target").arg(target.to_string());

    if let Some(value) = out_name {
        cmd.arg("--out-name").arg(value);
    }

    cmd.args(wasm_bindgen_flags(
        data.configured_profile(profile),
        source_map,
        source_map_variables,
    ));

    for arg in extra_args {
        cmd.arg(arg);
    }

    utils::run(cmd, "wasm-bindgen").context("Running the wasm-bindgen CLI")?;
    Ok(())
}

/// The flags for the profile's `[wasm-bindgen]` settings, and `--source-map`
/// for a build with a source map, with `--source-map-variables` for one that
/// lists variables. The module keeps its DWARF only with `dwarf-debug-info`.
fn wasm_bindgen_flags(
    profile: &CargoWasmPackProfile,
    source_map: bool,
    source_map_variables: bool,
) -> Vec<&'static str> {
    let mut flags = Vec::new();
    if profile.wasm_bindgen_debug_js_glue() {
        flags.push("--debug");
    }
    if !profile.wasm_bindgen_demangle_name_section() {
        flags.push("--no-demangle");
    }
    if profile.wasm_bindgen_dwarf_debug_info() {
        flags.push("--keep-debug");
    }
    if profile.wasm_bindgen_omit_default_module_path() {
        flags.push("--omit-default-module-path");
    }
    if profile.wasm_bindgen_split_linked_modules() {
        flags.push("--split-linked-modules");
    }
    if source_map {
        flags.push("--source-map");
        if source_map_variables {
            flags.push("--source-map-variables");
        }
    }
    flags
}

/// Whether the wasm-bindgen CLI has `--source-map`: for the one worker-build
/// installs, from the crate's wasm-bindgen `version`, which it matches. A
/// `WASM_BINDGEN_BIN` override is trusted, as for the other version checks;
/// one without `--source-map` fails with wasm-bindgen's own error.
fn has_source_map_flag(version: &str, bindgen_override: bool) -> Result<bool> {
    if bindgen_override {
        return Ok(true);
    }
    Ok(semver::Version::parse(version)? >= *MIN_SOURCE_MAP_WASM_BINDGEN_VERSION)
}

/// Appends the wasm features worker-build always enables to the profile's `wasm-opt` args,
/// except those the args already enable or disable.
fn wasm_opt_args(mut args: Vec<String>) -> Vec<String> {
    // Explicit feature set rather than --all-features so that new binaryen
    // encodings (e.g. compact imports) are never emitted before workerd
    // supports them. Covers rustc wasm32-unknown-unknown defaults, the
    // exception handling used by wasm-bindgen catch wrappers, and the SIMD
    // that `cargo_build_wasm` enables.
    for feature in [
        "mutable-globals",
        "sign-ext",
        "nontrapping-float-to-int",
        "bulk-memory",
        "multivalue",
        "reference-types",
        "exception-handling",
        "simd",
    ] {
        let (enable, disable) = (
            format!("--enable-{feature}"),
            format!("--disable-{feature}"),
        );
        if !args.iter().any(|arg| *arg == enable || *arg == disable) {
            args.push(enable);
        }
    }
    args
}

fn rename(from: &Path, to: &Path) -> Result<()> {
    std::fs::rename(from, to)
        .with_context(|| format!("Failed to rename {} to {}", from.display(), to.display()))
}

/// Remove the map beside the module at `wasm`, and the module's
/// `sourceMappingURL`.
fn remove_source_map(wasm: &Path) -> Result<()> {
    let map = wasm.with_extension("wasm.map");
    if map.is_file() {
        std::fs::remove_file(&map)
            .with_context(|| format!("Failed to remove {}", map.display()))?;
    }
    let updated = source_map::remove_source_mapping_url(&std::fs::read(wasm)?)?;
    std::fs::write(wasm, updated).with_context(|| format!("Failed to write {}", wasm.display()))
}

/// Whether the map at `path` names any source; an error if it isn't a map.
fn has_map_sources(path: &Path) -> Result<bool> {
    source_map::has_sources(&std::fs::read_to_string(path)?)
        .with_context(|| format!("Invalid source map {}", path.display()))
}

/// Whether the map at `path` has generated ranges; an error if it isn't a map.
fn has_map_ranges(path: &Path) -> Result<bool> {
    source_map::has_ranges(&std::fs::read_to_string(path)?)
        .with_context(|| format!("Invalid source map {}", path.display()))
}

/// Execute the `wasm-opt` at `wasm_opt` over wasm binaries found in
/// `out_dir`. Passes `args` to each invocation of `wasm-opt`, and with
/// `source_map`, updates each binary's `<name>.wasm.map` with it.
pub fn wasm_opt_run(
    wasm_opt: &Path,
    out_dir: &Path,
    args: &[String],
    source_map: bool,
) -> Result<()> {
    PBAR.info("Optimizing wasm binaries with `wasm-opt`...");
    // worker-build passes the map flags itself, so that the map it finishes
    // is the one wasm-opt wrote.
    let map_flag = |arg: &String| {
        matches!(
            arg.as_str(),
            "--input-source-map" | "-ism" | "--output-source-map" | "-osm"
        )
    };
    if source_map {
        if let Some(flag) = args.iter().find(|arg| map_flag(arg)) {
            bail!(
                "The `wasm-opt` args pass `{flag}`, but with `source-map = true` worker-build \
                 passes the source map to wasm-opt itself. Remove it from the args."
            );
        }
    }

    let (mut stripped, mut dropped_scopes) = (false, false);
    for file in out_dir.read_dir()? {
        let file = file?;
        let path = file.path();
        if path.extension().and_then(|s| s.to_str()) != Some("wasm") {
            continue;
        }

        let tmp = path.with_extension("wasm-opt.wasm");
        let mut cmd = Command::new(wasm_opt);
        cmd.arg(&path).arg("-o").arg(&tmp).args(args);
        let map = path.with_extension("wasm.map");
        let tmp_map = path.with_extension("wasm-opt.wasm.map");
        let source_map = source_map && map.is_file();
        let had_ranges = source_map && has_map_ranges(&map)?;
        if source_map {
            cmd.arg("--input-source-map")
                .arg(&map)
                .arg("--output-source-map")
                .arg(&tmp_map);
        }
        utils::run(cmd, "wasm-opt")?;
        rename(&tmp, &path)?;
        if source_map {
            rename(&tmp_map, &map)?;
            // The map named sources before (`check_source_map`).
            let has_ranges = has_map_ranges(&map)?;
            if !has_map_sources(&map)? {
                stripped = true;
                remove_source_map(&path)?;
            }
            dropped_scopes |= had_ranges && !has_ranges;
        }
    }
    if stripped {
        PBAR.warn(
            "The `wasm-opt` args strip debug info, which removes the source map's locations, so \
             the build has no source map. To drop only the DWARF, use `--strip-dwarf` instead \
             of `--strip-debug`.",
        );
    } else if dropped_scopes {
        PBAR.info(
            "wasm-opt dropped the source map's scopes, so stack traces show no frames for \
             inlined calls.",
        );
    }

    Ok(())
}

#[cfg(test)]
mod test {
    use super::{
        has_source_map_flag, hints_wasm_opt_args, manifest, manifest::CargoWasmPackProfile,
        strip_names, wasm_bindgen_flags, wasm_opt_args, wasm_opt_run, ArtifactDebuginfo, Build,
        BuildOptions, BuildProfile, HintsWasmOpt,
    };
    use crate::build::utils::TempDir;
    use crate::versions::MIN_SOURCE_MAP_WASM_BINDGEN_VERSION;
    use crate::wasm_util::{append_u32_leb128, append_wasm_name};
    use std::path::{Path, PathBuf};

    #[test]
    fn test_hints_wasm_opt_args() {
        let run = |args: &[&str], dwarf, source_map| {
            let mut args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            let result = hints_wasm_opt_args(&mut args, dwarf, source_map);
            (result, args)
        };
        let s = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(
            run(&["-O", "-g"], true, true),
            (HintsWasmOpt::Unchanged, s(&["-O", "-g"]))
        );
        assert_eq!(
            run(&["-O", "--debuginfo"], false, false),
            (HintsWasmOpt::Unchanged, s(&["-O", "--debuginfo"]))
        );
        assert_eq!(
            run(&["-O3"], true, false),
            (HintsWasmOpt::NoHints, s(&["-O3"]))
        );
        assert_eq!(
            run(&["-O3"], false, true),
            (HintsWasmOpt::NoHints, s(&["-O3"]))
        );
        assert_eq!(
            run(&["-O3"], false, false),
            (HintsWasmOpt::NamesForHints, s(&["-O3", "--debuginfo"]))
        );
    }

    fn process_steps(no_opt: bool, emscripten: bool) -> Vec<&'static str> {
        Build::get_process_steps(no_opt, emscripten)
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    #[test]
    fn test_source_map_finished_after_wasm_opt() {
        assert_eq!(
            process_steps(false, false)[2..],
            [
                "step_run_wasm_bindgen",
                "step_run_wasm_opt",
                "step_add_compilation_hints",
                "step_finish_source_map",
                "step_create_json"
            ]
        );
        assert_eq!(
            process_steps(true, false)[2..],
            [
                "step_run_wasm_bindgen",
                "step_add_compilation_hints",
                "step_finish_source_map",
                "step_create_json"
            ]
        );
        assert!(!process_steps(false, true).contains(&"step_finish_source_map"));
    }

    /// A release profile, with `dwarf-debug-info` set to `dwarf`.
    fn profile(dwarf: bool) -> CargoWasmPackProfile {
        toml::from_str(&format!(
            "source-map = true\n\
             [wasm-bindgen]\n\
             debug-js-glue = false\n\
             demangle-name-section = true\n\
             dwarf-debug-info = {dwarf}\n\
             omit-default-module-path = false\n\
             split-linked-modules = false\n"
        ))
        .unwrap()
    }

    #[test]
    fn test_wasm_bindgen_flags_source_map() {
        let flags = |dwarf, map, variables| wasm_bindgen_flags(&profile(dwarf), map, variables);
        assert_eq!(flags(false, false, false), [] as [&str; 0]);
        assert_eq!(flags(false, true, false), ["--source-map"]);
        assert_eq!(
            flags(false, true, true),
            ["--source-map", "--source-map-variables"]
        );
        // Variables only come with a map.
        assert_eq!(flags(false, false, true), [] as [&str; 0]);
        // wasm-bindgen drops the DWARF unless asked to keep it.
        assert_eq!(flags(true, true, false), ["--keep-debug", "--source-map"]);
        assert_eq!(flags(true, false, false), ["--keep-debug"]);
    }

    /// `source-map-variables` is off unless the profile sets it, and then has
    /// no effect without a map, for `--emscripten` or when wasm-opt runs.
    #[test]
    fn test_source_map_variables_dropped() {
        let dir = temp_dir("source-map-variables-dropped");
        let build = |profile: BuildProfile, settings: &str| {
            let mut build = build_in(&dir.0);
            let manifest = dir.0.join("Cargo.toml");
            let mut toml = std::fs::read_to_string(&manifest).unwrap();
            let name = match &profile {
                BuildProfile::Dev => "dev",
                _ => "release",
            };
            toml.push_str(&format!(
                "[package.metadata.wasm-pack.profile.{name}]\n{settings}"
            ));
            std::fs::write(&manifest, toml).unwrap();
            build.crate_data = manifest::CrateData::new(&dir.0, None).unwrap();
            build.profile = profile;
            build
        };
        let dropped = |build: &Build| build.source_map_variables_dropped().map(|_| ());
        assert!(!build(BuildProfile::Dev, "").wants_source_map_variables());
        assert!(!build(BuildProfile::Release, "").wants_source_map_variables());

        let on = "source-map = true\nsource-map-variables = true\n";
        let dev = build(BuildProfile::Dev, on);
        assert!(dev.wants_source_map_variables());
        assert_eq!(dropped(&dev), None);

        let no_map = build(BuildProfile::Dev, "source-map-variables = true\n");
        let reason = no_map.source_map_variables_dropped().unwrap();
        assert!(reason.contains("without `source-map = true`"), "{reason}");

        let mut emscripten = build(BuildProfile::Dev, on);
        emscripten.emscripten = true;
        let reason = emscripten.source_map_variables_dropped().unwrap();
        assert!(reason.contains("--emscripten"), "{reason}");

        let wasm_opt = build(BuildProfile::Dev, &format!("{on}wasm-opt = true\n"));
        let reason = wasm_opt.source_map_variables_dropped().unwrap();
        assert!(reason.contains("wasm-opt"), "{reason}");
        let mut release = build(BuildProfile::Release, on);
        assert!(dropped(&release).is_some());
        release.no_opt = true;
        assert_eq!(dropped(&release), None);
    }

    #[test]
    fn test_runs_wasm_opt() {
        let dir = temp_dir("runs-wasm-opt");
        let mut build = build_in(&dir.0);
        // The release profile runs wasm-opt, unless `--no-opt`.
        assert!(build.runs_wasm_opt());
        build.no_opt = true;
        assert!(!build.runs_wasm_opt());
        // The dev profile doesn't, unless it sets `wasm-opt`.
        build.no_opt = false;
        build.profile = BuildProfile::Dev;
        assert!(!build.runs_wasm_opt());
        let manifest = dir.0.join("Cargo.toml");
        let mut toml = std::fs::read_to_string(&manifest).unwrap();
        toml.push_str("[package.metadata.wasm-pack.profile.dev]\nwasm-opt = true\n");
        std::fs::write(&manifest, toml).unwrap();
        build.crate_data = manifest::CrateData::new(&dir.0, None).unwrap();
        assert!(build.runs_wasm_opt());
    }

    #[test]
    fn test_has_source_map_flag() {
        assert!(!has_source_map_flag("0.2.130", false).unwrap());
        let min = MIN_SOURCE_MAP_WASM_BINDGEN_VERSION.to_string();
        assert!(has_source_map_flag(&min, false).unwrap());
        assert!(has_source_map_flag("1.0.0", false).unwrap());
        // An override is trusted, whatever the crate's version.
        assert!(has_source_map_flag("0.2.130", true).unwrap());
    }

    /// A temporary directory for `name`.
    fn temp_dir(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("wb-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    /// Write a shell script running `script` to `path`.
    #[cfg(unix)]
    fn fake_exe(path: PathBuf, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A process another test forks may hold it open for writing for a
        // moment, until which it can't run.
        while std::process::Command::new(&path)
            .output()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::ExecutableFileBusy)
        {}
        path
    }

    /// A module whose `name` section names function 0 `f`, and whose
    /// `sourceMappingURL` is `old.map`.
    fn module() -> Vec<u8> {
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        for (name, content) in [
            ("name", &b"\x01\x04\x01\x00\x01f"[..]),
            ("sourceMappingURL", b"\x07old.map"),
        ] {
            let mut payload = Vec::new();
            append_wasm_name(&mut payload, name).unwrap();
            payload.extend_from_slice(content);
            wasm.push(0);
            append_u32_leb128(&mut wasm, payload.len() as u32);
            wasm.extend_from_slice(&payload);
        }
        wasm
    }

    fn contains(wasm: &[u8], text: &str) -> bool {
        wasm.windows(text.len()).any(|w| w == text.as_bytes())
    }

    const MAP: &str = r#"{"version":3,"sources":["/w/src/lib.rs"],"names":[],"mappings":"gBAAA","scopes":["BFAAA,CBA"],"ranges":["EGgBAA,FC"]}"#;
    const EMPTY_MAP: &str = r#"{"version":3,"sources":[],"names":[],"mappings":""}"#;

    /// A wasm-opt that copies the module, and with `--output-source-map`
    /// the map, which `--strip-debug` empties, as Binaryen does.
    #[cfg(unix)]
    const FAKE_WASM_OPT: &str = r#"in=$1; out=$3; shift 3
cp "$in" "$out"
while [ $# -gt 0 ]; do
  case $1 in
    --input-source-map) map=$2; shift ;;
    --output-source-map) out_map=$2; shift ;;
    --strip-debug) strip=1 ;;
  esac
  shift
done
if [ -n "$out_map" ]; then
  if [ -n "$strip" ]; then echo '{"version":3,"sources":[],"names":[],"mappings":""}' > "$out_map"
  else cp "$map" "$out_map"; fi
fi"#;

    #[cfg(unix)]
    #[test]
    fn test_wasm_opt_run_source_map() {
        let dir = temp_dir("wasm-opt-run");
        let wasm_opt = fake_exe(dir.0.join("wasm-opt"), FAKE_WASM_OPT);
        let out = dir.0.join("out");
        std::fs::create_dir(&out).unwrap();
        let wasm = out.join("index_bg.wasm");
        let map = out.join("index_bg.wasm.map");
        let run = |args: &[&str], source_map| {
            std::fs::write(&wasm, module()).unwrap();
            std::fs::write(&map, MAP).unwrap();
            let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
            wasm_opt_run(&wasm_opt, &out, &args, source_map).unwrap();
            let mut files: Vec<_> = std::fs::read_dir(&out)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            files.sort();
            files
        };

        // wasm-opt updates the map in place.
        assert_eq!(run(&["-O"], true), ["index_bg.wasm", "index_bg.wasm.map"]);
        assert_eq!(std::fs::read_to_string(&map).unwrap(), MAP);
        assert_eq!(std::fs::read(&wasm).unwrap(), module());

        // `--strip-debug` empties the map, so the build has none.
        assert_eq!(run(&["-O", "--strip-debug"], true), ["index_bg.wasm"]);
        let stripped = std::fs::read(&wasm).unwrap();
        assert!(!contains(&stripped, "sourceMappingURL"));
        assert!(contains(&stripped, "name"));

        // Without a source map, wasm-opt gets no map flags.
        assert_eq!(
            run(&["--strip-debug"], false),
            ["index_bg.wasm", "index_bg.wasm.map"]
        );
        assert_eq!(std::fs::read_to_string(&map).unwrap(), MAP);

        // Map flags in the args conflict with the ones worker-build passes.
        for flag in ["--input-source-map", "-ism", "--output-source-map", "-osm"] {
            let args = ["-O".to_string(), flag.to_string(), "x.map".to_string()];
            let error = wasm_opt_run(&wasm_opt, &out, &args, true).unwrap_err();
            assert!(error.to_string().contains(flag), "{error}");
        }
        // A map that isn't JSON is an error, not a map without sources.
        std::fs::write(&map, "{").unwrap();
        let error = wasm_opt_run(&wasm_opt, &out, &["-O".to_string()], true).unwrap_err();
        assert!(
            format!("{error:#}").contains("Invalid source map"),
            "{error:#}"
        );
    }

    /// A `Build` of a crate in `dir` called `app`, as for `--release`, that
    /// writes a source map.
    fn build_in(dir: &Path) -> Build {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "").unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\
             [lib]\ncrate-type = [\"cdylib\"]\n[workspace]\n",
        )
        .unwrap();
        let mut build = Build::try_from_opts(BuildOptions {
            path: Some(dir.to_path_buf()),
            out_dir: "build".into(),
            out_name: Some("index".into()),
            ..Default::default()
        })
        .unwrap();
        build.source_map = true;
        std::fs::create_dir_all(&build.out_dir).unwrap();
        build
    }

    #[test]
    fn test_check_source_map() {
        let dir = temp_dir("check-source-map");
        let build = build_in(&dir.0);
        let wasm = build.out_dir.join("index_bg.wasm");
        let map = build.out_dir.join("index_bg.wasm.map");
        std::fs::write(&wasm, module()).unwrap();
        std::fs::write(&map, MAP).unwrap();
        assert!(build.check_source_map().unwrap());
        assert_eq!(std::fs::read(&wasm).unwrap(), module());

        // A module without line tables gets an empty map.
        std::fs::write(&map, EMPTY_MAP).unwrap();
        assert!(!build.check_source_map().unwrap());
        assert!(!map.exists());
        assert!(!contains(
            &std::fs::read(&wasm).unwrap(),
            "sourceMappingURL"
        ));

        // Or none.
        std::fs::write(&wasm, module()).unwrap();
        assert!(!build.check_source_map().unwrap());
        assert!(!contains(
            &std::fs::read(&wasm).unwrap(),
            "sourceMappingURL"
        ));
    }

    #[test]
    fn test_finish_source_map() {
        let dir = temp_dir("finish-source-map");
        let mut build = build_in(&dir.0);
        let root = build.crate_data.workspace_root().to_path_buf();
        let wasm = build.out_dir.join("index_bg.wasm");
        let map = build.out_dir.join("index_bg.wasm.map");
        std::fs::write(&wasm, module()).unwrap();
        // An absolute source, and one relative to the workspace root, as
        // from `--remap-path-prefix`.
        let lib = root.join("src/lib.rs");
        let json = serde_json::json!({
            "version": 3,
            "sources": [lib.to_str().unwrap(), "src/util.rs"],
            "names": [],
            "mappings": "gBAAA,CAAC",
        });
        std::fs::write(&map, json.to_string()).unwrap();
        build.step_finish_source_map().unwrap();

        let finished: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&map).unwrap()).unwrap();
        assert_eq!(
            finished["sources"],
            serde_json::json!(["src/lib.rs", "src/util.rs"])
        );
        assert_eq!(finished["file"], "index_bg.wasm");
        assert_eq!(
            finished["x_cloudflare_wasm_function_names"],
            serde_json::json!(["f"])
        );
        // Release maps have no source text.
        assert!(finished.get("sourcesContent").is_none());
        let finished = std::fs::read(&wasm).unwrap();
        assert!(contains(&finished, "index_bg.wasm.map"));
        assert!(!contains(&finished, "old.map"));
        assert!(contains(&finished, "name"));

        // A dev map embeds the text of each source it can read.
        build.profile = BuildProfile::Dev;
        std::fs::write(&lib, "pub fn f() {}\n").unwrap();
        std::fs::write(&wasm, module()).unwrap();
        std::fs::write(&map, json.to_string()).unwrap();
        build.step_finish_source_map().unwrap();
        let finished: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&map).unwrap()).unwrap();
        assert_eq!(
            finished["sources"],
            serde_json::json!(["src/lib.rs", "src/util.rs"])
        );
        assert_eq!(
            finished["sourcesContent"],
            serde_json::json!(["pub fn f() {}\n", null])
        );

        // Without a map, e.g. after `check_source_map` removed it, there is
        // nothing to finish.
        std::fs::remove_file(&map).unwrap();
        build.step_finish_source_map().unwrap();
        assert!(!map.exists());
    }

    #[test]
    fn test_strip_names() {
        let none = Some(&ArtifactDebuginfo::None);
        assert!(strip_names(&BuildProfile::Release, none));
        assert!(strip_names(&BuildProfile::Custom("small".into()), none));
        assert!(!strip_names(&BuildProfile::Profiling, none));
        assert!(!strip_names(&BuildProfile::Release, None));
        for kept in [
            ArtifactDebuginfo::LineDirectivesOnly,
            ArtifactDebuginfo::LineTablesOnly,
            ArtifactDebuginfo::Limited,
            ArtifactDebuginfo::Full,
        ] {
            assert!(!strip_names(&BuildProfile::Release, Some(&kept)), "{kept}");
        }
    }

    /// The args wasm-opt runs with for a profile's `wasm-opt` setting.
    fn args(profile: &str) -> Option<Vec<String>> {
        toml::from_str::<CargoWasmPackProfile>(profile)
            .unwrap()
            .wasm_opt_args()
            .map(wasm_opt_args)
    }

    #[test]
    fn test_wasm_opt_args_enable_simd() {
        assert!(args("wasm-opt = true")
            .unwrap()
            .contains(&"--enable-simd".to_owned()));
        let opted_out = args(r#"wasm-opt = ["-O", "--disable-simd"]"#).unwrap();
        assert!(!opted_out.contains(&"--enable-simd".to_owned()));
        let explicit = args(r#"wasm-opt = ["-O", "--enable-simd"]"#).unwrap();
        assert_eq!(explicit.iter().filter(|a| *a == "--enable-simd").count(), 1);
    }

    #[test]
    fn test_wasm_opt_args_enabled_keeps_names() {
        let args = args("wasm-opt = true").unwrap();
        assert_eq!(&args[..2], ["-O", "--debuginfo"]);
        assert!(args[2..].iter().all(|arg| arg.starts_with("--enable-")));
    }

    #[test]
    fn test_wasm_opt_args_explicit_args_used_as_written() {
        let args = args(r#"wasm-opt = ["-O"]"#).unwrap();
        assert_eq!(args[0], "-O");
        assert!(args[1..].iter().all(|arg| arg.starts_with("--enable-")));
    }

    #[test]
    fn test_wasm_opt_args_disabled() {
        assert_eq!(args("wasm-opt = false"), None);
    }
}

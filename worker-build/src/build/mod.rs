use crate::binary::{GetBinary, WasmOpt};
use crate::emoji;
use crate::emscripten;
use crate::lockfile::{DepCheckError, Lockfile};
use crate::source_map;
use crate::versions::{
    CUR_WORKER_VERSION, LATEST_WASM_BINDGEN_VERSION, MIN_EMSCRIPTEN_DEBUG_WASM_BINDGEN_VERSION,
    MIN_WASM_BINDGEN_LIB_VERSION, MIN_WORKER_LIB_VERSION,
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
use manifest::CrateData;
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
    pub no_wasm_opt: bool,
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
    /// The bin's debug level as Cargo resolved it, read for builds with a
    /// source map.
    pub debuginfo: Option<ArtifactDebuginfo>,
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

    #[clap(long = "no-wasm-opt", conflicts_with = "emscripten")]
    /// Shrink the wasm binary with wasm-minify instead of running wasm-opt.
    /// Requires worker-build to be built with the `wasm-minify` feature.
    pub no_wasm_opt: bool,

    /// List of extra options to pass to `cargo build`
    pub extra_options: Vec<String>,

    #[clap(long, hide = true)]
    /// Pass-through for --no-panic-recovery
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
            no_wasm_opt: build_opts.no_wasm_opt,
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
            debuginfo: None,
        })
    }

    /// Prepare this `Build` command.
    pub fn init(&mut self) -> Result<()> {
        if self.emscripten && self.panic_unwind {
            bail!("--panic-unwind is not supported with --emscripten");
        }
        if self.no_wasm_opt {
            if !cfg!(feature = "wasm-minify") {
                bail!(
                    "--no-wasm-opt requires worker-build to be built with the `wasm-minify` feature:\n\
                     cargo install worker-build --features wasm-minify"
                );
            }
            if self
                .crate_data
                .configured_profile(self.profile.clone())
                .wasm_opt_has_explicit_args()
            {
                bail!(
                    "--no-wasm-opt cannot be combined with explicit `wasm-opt` args in \
                     [package.metadata.wasm-pack.profile]. Remove the args or drop --no-wasm-opt."
                );
            }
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
        info!("Done in {}.", &duration);
        info!(
            "Your wasm pkg is ready to publish at {}.",
            self.out_dir.display()
        );

        PBAR.info(&format!("{}Done in {}", emoji::SPARKLE, &duration));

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
        }

        steps.extend(steps![step_create_json,]);
        steps
    }

    fn step_check_rustc_version(&mut self) -> Result<()> {
        info!("Checking rustc version...");
        let version = target::check_rustc_version()?;
        let msg = format!("rustc version is {version}.");
        info!("{}", &msg);
        Ok(())
    }

    fn step_check_crate_config(&mut self) -> Result<()> {
        info!("Checking crate configuration...");
        if self.emscripten {
            self.bin = Some(self.crate_data.resolve_bin_target(self.bin.as_deref())?);
            self.source_map = self
                .crate_data
                .configured_profile(self.profile.clone())
                .source_map();
        } else {
            self.crate_data.check_crate_config()?;
            if self
                .crate_data
                .configured_profile(self.profile.clone())
                .source_map()
            {
                PBAR.warn("`source-map` is only supported for --emscripten builds and is ignored.");
            }
        }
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
                });
        self.debuginfo = target::cargo_build_wasm(
            &self.crate_path,
            self.profile.clone(),
            &self.extra_options,
            self.panic_unwind,
            emscripten,
        )?;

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
        if self.source_map {
            self.collect_source_map(&out, wasm_name, &wasm_out)?;
        }
        Ok(())
    }

    /// Copy the source map emcc wrote beside the link output to
    /// `<wasm_out>.map`, and point `wasm_out`'s `sourceMappingURL` at it.
    /// The map gets the module's function names, which stay in `wasm_out`
    /// unless `strip_names`.
    fn collect_source_map(&self, out: &Path, wasm_name: &str, wasm_out: &str) -> Result<()> {
        let wasm = std::fs::read(out.join(wasm_name))?;
        let map_path = source_map::find_link_map(link_output_dirs(out), wasm_name, &wasm)
            .ok_or_else(|| {
                anyhow!(
                    "emcc wrote no source map for {wasm_name} under {}",
                    out.display()
                )
            })?;
        let roots = source_map::SourceRoots {
            crate_dir: self.crate_path.clone(),
            workspace_root: self.crate_data.workspace_root().to_path_buf(),
            cargo_home: source_map::cargo_home(),
            rust_src: source_map::rust_src(&self.crate_path, self.panic_unwind),
        };
        let map = source_map::relocate_map(
            &std::fs::read_to_string(&map_path)
                .with_context(|| format!("Failed to read {}", map_path.display()))?,
            map_path.parent().unwrap(),
            &roots,
            wasm_out,
        )
        .with_context(|| format!("Invalid source map {}", map_path.display()))?;
        if !map.has_crate_sources {
            // worker-build raises the debug level itself, so this means it
            // couldn't read the profile, or something overrode the level.
            PBAR.warn(&format!(
                "The source map has no locations in {}, which was compiled without DWARF line \
                 tables. Set `debug = \"line-tables-only\"` in the Cargo profile so stack traces \
                 map to your code, and check that no per-package profile, `--config` or \
                 `-Cdebuginfo` in `RUSTFLAGS` turns them off.",
                self.crate_path.display()
            ));
        }
        let map_out = format!("{wasm_out}.map");
        let wasm_out = self.out_dir.join(wasm_out);
        let updated = source_map::set_source_mapping_url(&std::fs::read(&wasm_out)?, &map_out)?;
        let strip = strip_names(&self.profile, self.debuginfo.as_ref());
        let (json, updated) = match source_map::move_function_names(&map.json, &updated, strip) {
            Ok(moved) => moved,
            Err(e) => {
                PBAR.warn(&format!(
                    "The module keeps its name section, as its function names could not be \
                     added to the source map: {e:#}"
                ));
                (map.json, updated)
            }
        };
        std::fs::write(self.out_dir.join(&map_out), json)?;
        std::fs::write(&wasm_out, updated)
            .with_context(|| format!("Failed to write {}", wasm_out.display()))?;
        Ok(())
    }

    fn step_create_dir(&mut self) -> Result<()> {
        info!("Creating a pkg directory...");
        create_pkg_dir(&self.out_dir)?;
        info!("Created a pkg directory at {:#?}.", &self.crate_path);
        Ok(())
    }

    fn step_create_json(&mut self) -> Result<()> {
        self.crate_data
            .write_package_json(&self.out_dir, &self.scope, self.disable_dts)?;
        info!(
            "Wrote a package.json at {:#?}.",
            &self.out_dir.join("package.json")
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
            &self.extra_args,
            &self.extra_options,
        )?;
        info!("wasm bindings were built at {:#?}.", &self.out_dir);
        Ok(())
    }

    fn step_run_wasm_opt(&mut self) -> Result<()> {
        let profile = self.crate_data.configured_profile(self.profile.clone());
        let Some(args) = profile.wasm_opt_args() else {
            return Ok(());
        };
        if self.no_wasm_opt {
            #[cfg(feature = "wasm-minify")]
            {
                info!("executing wasm-minify");
                return wasm_minify_run(&self.out_dir, profile.wasm_bindgen_dwarf_debug_info());
            }
            #[cfg(not(feature = "wasm-minify"))]
            unreachable!("Build::init rejects --no-wasm-opt without the wasm-minify feature");
        }
        let args = wasm_opt_args(args);
        info!("executing wasm-opt with {args:?}");
        wasm_opt_run(&self.out_dir, &args).map_err(|e| {
            anyhow!(
                "{e}\nTo disable `wasm-opt`, add `wasm-opt = false` to your package metadata in your `Cargo.toml`."
            )
        })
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

    let profile = data.configured_profile(profile);
    if profile.wasm_bindgen_debug_js_glue() {
        cmd.arg("--debug");
    }
    if !profile.wasm_bindgen_demangle_name_section() {
        cmd.arg("--no-demangle");
    }
    if profile.wasm_bindgen_dwarf_debug_info() {
        cmd.arg("--keep-debug");
    }
    if profile.wasm_bindgen_omit_default_module_path() {
        cmd.arg("--omit-default-module-path");
    }
    if profile.wasm_bindgen_split_linked_modules() {
        cmd.arg("--split-linked-modules");
    }

    for arg in extra_args {
        cmd.arg(arg);
    }

    utils::run(cmd, "wasm-bindgen").context("Running the wasm-bindgen CLI")?;
    Ok(())
}

/// Appends the wasm features worker-build always enables to the profile's `wasm-opt` args.
fn wasm_opt_args(mut args: Vec<String>) -> Vec<String> {
    // Explicit feature set rather than --all-features so that new binaryen
    // encodings (e.g. compact imports) are never emitted before workerd
    // supports them. Covers rustc wasm32-unknown-unknown defaults plus the
    // exception handling used by wasm-bindgen catch wrappers.
    for feature in [
        "mutable-globals",
        "sign-ext",
        "nontrapping-float-to-int",
        "bulk-memory",
        "multivalue",
        "reference-types",
        "exception-handling",
    ] {
        args.push(format!("--enable-{feature}"));
    }
    args
}

/// Shrink every wasm binary in `out_dir` in place with wasm-minify's default
/// pipeline. `keep_dwarf` keeps the DWARF that `wasm-bindgen --keep-debug`
/// left in, as `wasm-opt --debuginfo` does.
#[cfg(feature = "wasm-minify")]
pub fn wasm_minify_run(out_dir: &Path, keep_dwarf: bool) -> Result<()> {
    PBAR.info("Optimizing wasm binaries with `wasm-minify`...");

    for file in out_dir.read_dir()? {
        let path = file?.path();
        if path.extension().and_then(|s| s.to_str()) != Some("wasm") {
            continue;
        }

        let wasm =
            std::fs::read(&path).with_context(|| format!("Failed to read {}", path.display()))?;
        let mut config = walrus::ModuleConfig::new();
        config.generate_dwarf(keep_dwarf);
        wasm_minify::reorder_functions(&mut config);
        let mut module = config
            .parse(&wasm)
            .map_err(|e| anyhow!("wasm-minify failed on {}: {e:#}", path.display()))?;
        wasm_minify::optimize(&mut module);
        std::fs::write(&path, module.emit_wasm())
            .with_context(|| format!("Failed to write {}", path.display()))?;
    }

    Ok(())
}

/// Execute `wasm-opt` over wasm binaries found in `out_dir`, downloading if
/// necessary into `cache`. Passes `args` to each invocation of `wasm-opt`.
pub fn wasm_opt_run(out_dir: &Path, args: &[String]) -> Result<()> {
    let wasm_opt_path = WasmOpt.get_binary(None)?.0;

    PBAR.info("Optimizing wasm binaries with `wasm-opt`...");

    for file in out_dir.read_dir()? {
        let file = file?;
        let path = file.path();
        if path.extension().and_then(|s| s.to_str()) != Some("wasm") {
            continue;
        }

        let tmp = path.with_extension("wasm-opt.wasm");
        let mut cmd = Command::new(&wasm_opt_path);
        cmd.arg(&path).arg("-o").arg(&tmp).args(args);
        utils::run(cmd, "wasm-opt")?;
        std::fs::rename(&tmp, &path)
            .with_context(|| format!("Failed to rename {} to {}", tmp.display(), path.display()))?;
    }

    Ok(())
}

#[cfg(test)]
mod test {
    use super::{
        manifest::CargoWasmPackProfile, strip_names, wasm_opt_args, ArtifactDebuginfo, BuildProfile,
    };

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

    #[test]
    fn test_wasm_opt_has_explicit_args() {
        let explicit = |profile| {
            toml::from_str::<CargoWasmPackProfile>(profile)
                .unwrap()
                .wasm_opt_has_explicit_args()
        };
        assert!(explicit(r#"wasm-opt = ["-Oz"]"#));
        assert!(!explicit("wasm-opt = true"));
        assert!(!explicit("wasm-opt = false"));
        assert!(!explicit(""));
    }
}

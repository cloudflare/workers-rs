//! Reading and writing Cargo.toml and package.json manifests.

use anyhow::{anyhow, bail, Context, Result};

use crate::build::BuildProfile;
use crate::build::PBAR;
use cargo_metadata::{CrateType, Metadata, TargetKind};
use serde::{self, Deserialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use strsim::levenshtein;

use serde::Serialize;

#[derive(Serialize)]
pub struct Repository {
    #[serde(rename = "type")]
    pub ty: String,
    pub url: String,
}

#[derive(Serialize)]
pub struct ESModulesPackage {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub collaborators: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<Repository>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    pub main: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub types: Option<String>,
    #[serde(rename = "sideEffects")]
    pub side_effects: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<BTreeMap<String, String>>,
}

const WASM_PACK_METADATA_KEY: &str = "package.metadata.wasm-pack";

/// The `package.json` wasm-bindgen writes for snippet NPM dependencies.
#[derive(Deserialize)]
struct WasmBindgenPackageJson {
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
}

fn wasm_bindgen_npm_dependencies(contents: &str) -> Result<Option<BTreeMap<String, String>>> {
    let package: WasmBindgenPackageJson = serde_json::from_str(contents)?;
    Ok(Some(package.dependencies).filter(|deps| !deps.is_empty()))
}

/// Store for metadata learned about a crate
pub struct CrateData {
    pub data: Metadata,
    current_idx: usize,
    manifest: CargoManifest,
    out_name: Option<String>,
}

#[doc(hidden)]
#[derive(Deserialize)]
pub struct CargoManifest {
    package: CargoPackage,
}

#[derive(Deserialize)]
struct CargoPackage {
    name: String,

    #[serde(default)]
    metadata: CargoMetadata,
}

#[derive(Default, Deserialize)]
struct CargoMetadata {
    #[serde(default, rename = "wasm-pack")]
    wasm_pack: CargoWasmPack,
}

#[derive(Default, Deserialize)]
struct CargoWasmPack {
    #[serde(default)]
    profile: CargoWasmPackProfiles,
}

#[derive(Deserialize)]
struct CargoWasmPackProfiles {
    #[serde(
        default = "CargoWasmPackProfile::default_dev",
        deserialize_with = "CargoWasmPackProfile::deserialize_dev"
    )]
    dev: CargoWasmPackProfile,

    #[serde(
        default = "CargoWasmPackProfile::default_release",
        deserialize_with = "CargoWasmPackProfile::deserialize_release"
    )]
    release: CargoWasmPackProfile,

    #[serde(
        default = "CargoWasmPackProfile::default_profiling",
        deserialize_with = "CargoWasmPackProfile::deserialize_profiling"
    )]
    profiling: CargoWasmPackProfile,

    #[serde(
        default = "CargoWasmPackProfile::default_custom",
        deserialize_with = "CargoWasmPackProfile::deserialize_custom"
    )]
    custom: CargoWasmPackProfile,
}

impl Default for CargoWasmPackProfiles {
    fn default() -> CargoWasmPackProfiles {
        CargoWasmPackProfiles {
            dev: CargoWasmPackProfile::default_dev(),
            release: CargoWasmPackProfile::default_release(),
            profiling: CargoWasmPackProfile::default_profiling(),
            custom: CargoWasmPackProfile::default_custom(),
        }
    }
}

/// This is where configuration goes for wasm-bindgen, wasm-opt, wasm-snip, or
/// anything else being run.
#[derive(Default, Deserialize)]
pub struct CargoWasmPackProfile {
    #[serde(default, rename = "wasm-bindgen")]
    wasm_bindgen: CargoWasmPackProfileWasmBindgen,
    #[serde(default, rename = "wasm-opt")]
    wasm_opt: Option<CargoWasmPackProfileWasmOpt>,
    #[serde(default, rename = "source-map")]
    source_map: Option<bool>,
}

#[derive(Default, Deserialize)]
struct CargoWasmPackProfileWasmBindgen {
    #[serde(default, rename = "debug-js-glue")]
    debug_js_glue: Option<bool>,

    #[serde(default, rename = "demangle-name-section")]
    demangle_name_section: Option<bool>,

    #[serde(default, rename = "dwarf-debug-info")]
    dwarf_debug_info: Option<bool>,

    #[serde(default, rename = "omit-default-module-path")]
    omit_default_module_path: Option<bool>,

    #[serde(default, rename = "split-linked-modules")]
    split_linked_modules: Option<bool>,
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum CargoWasmPackProfileWasmOpt {
    Enabled(bool),
    ExplicitArgs(Vec<String>),
}

impl Default for CargoWasmPackProfileWasmOpt {
    fn default() -> Self {
        CargoWasmPackProfileWasmOpt::Enabled(false)
    }
}

impl CargoWasmPackProfile {
    fn default_dev() -> Self {
        CargoWasmPackProfile {
            wasm_bindgen: CargoWasmPackProfileWasmBindgen {
                debug_js_glue: Some(true),
                demangle_name_section: Some(true),
                dwarf_debug_info: Some(false),
                omit_default_module_path: Some(false),
                split_linked_modules: Some(false),
            },
            wasm_opt: None,
            source_map: Some(false),
        }
    }

    fn default_release() -> Self {
        CargoWasmPackProfile {
            wasm_bindgen: CargoWasmPackProfileWasmBindgen {
                debug_js_glue: Some(false),
                demangle_name_section: Some(true),
                dwarf_debug_info: Some(false),
                omit_default_module_path: Some(false),
                split_linked_modules: Some(false),
            },
            wasm_opt: Some(CargoWasmPackProfileWasmOpt::Enabled(true)),
            source_map: Some(false),
        }
    }

    fn default_profiling() -> Self {
        CargoWasmPackProfile {
            wasm_bindgen: CargoWasmPackProfileWasmBindgen {
                debug_js_glue: Some(false),
                demangle_name_section: Some(true),
                dwarf_debug_info: Some(false),
                omit_default_module_path: Some(false),
                split_linked_modules: Some(false),
            },
            // Profiling builds optimize for execution speed (-O3) while keeping
            // the Wasm names section (--debuginfo), matching `Enabled(true)`'s
            // default behavior on `wasm32-unknown-unknown` builds (out-of-binary
            // source-map function names are currently only supported for
            // `--emscripten` builds).
            wasm_opt: Some(CargoWasmPackProfileWasmOpt::ExplicitArgs(vec![
                "-O3".to_string(),
                "--debuginfo".to_string(),
            ])),
            source_map: Some(false),
        }
    }

    fn default_custom() -> Self {
        CargoWasmPackProfile {
            wasm_bindgen: CargoWasmPackProfileWasmBindgen {
                debug_js_glue: Some(false),
                demangle_name_section: Some(true),
                dwarf_debug_info: Some(false),
                omit_default_module_path: Some(false),
                split_linked_modules: Some(false),
            },
            wasm_opt: Some(CargoWasmPackProfileWasmOpt::Enabled(true)),
            source_map: Some(false),
        }
    }

    fn deserialize_dev<'de, D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let mut profile = <Option<Self>>::deserialize(deserializer)?.unwrap_or_default();
        profile.update_with_defaults(&Self::default_dev());
        Ok(profile)
    }

    fn deserialize_release<'de, D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let mut profile = <Option<Self>>::deserialize(deserializer)?.unwrap_or_default();
        profile.update_with_defaults(&Self::default_release());
        Ok(profile)
    }

    fn deserialize_profiling<'de, D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let mut profile = <Option<Self>>::deserialize(deserializer)?.unwrap_or_default();
        profile.update_with_defaults(&Self::default_profiling());
        Ok(profile)
    }

    fn deserialize_custom<'de, D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let mut profile = <Option<Self>>::deserialize(deserializer)?.unwrap_or_default();
        profile.update_with_defaults(&Self::default_custom());
        Ok(profile)
    }

    fn update_with_defaults(&mut self, defaults: &Self) {
        macro_rules! d {
            ( $( $path:ident ).* ) => {
                self. $( $path ).* .get_or_insert(defaults. $( $path ).* .unwrap());
            }
        }
        d!(wasm_bindgen.debug_js_glue);
        d!(wasm_bindgen.demangle_name_section);
        d!(wasm_bindgen.dwarf_debug_info);
        d!(wasm_bindgen.omit_default_module_path);
        d!(wasm_bindgen.split_linked_modules);
        d!(source_map);

        if self.wasm_opt.is_none() {
            self.wasm_opt = defaults.wasm_opt.clone();
        }
    }

    /// Get this profile's configured `[wasm-bindgen.debug-js-glue]` value.
    pub fn wasm_bindgen_debug_js_glue(&self) -> bool {
        self.wasm_bindgen.debug_js_glue.unwrap()
    }

    /// Get this profile's configured `[wasm-bindgen.demangle-name-section]` value.
    pub fn wasm_bindgen_demangle_name_section(&self) -> bool {
        self.wasm_bindgen.demangle_name_section.unwrap()
    }

    /// Get this profile's configured `[wasm-bindgen.dwarf-debug-info]` value.
    pub fn wasm_bindgen_dwarf_debug_info(&self) -> bool {
        self.wasm_bindgen.dwarf_debug_info.unwrap()
    }

    /// Get this profile's configured `[wasm-bindgen.omit-default-module-path]` value.
    pub fn wasm_bindgen_omit_default_module_path(&self) -> bool {
        self.wasm_bindgen.omit_default_module_path.unwrap()
    }

    /// Get this profile's configured `[wasm-bindgen.split-linked-modules]` value.
    pub fn wasm_bindgen_split_linked_modules(&self) -> bool {
        self.wasm_bindgen.split_linked_modules.unwrap()
    }

    /// Get this profile's configured `source-map` value: emit a Wasm source map
    /// for `--emscripten` builds.
    pub fn source_map(&self) -> bool {
        self.source_map.unwrap()
    }

    /// Get this profile's configured arguments for `wasm-opt`, if enabled.
    /// `wasm-opt = true` keeps the Wasm names section; explicit args are used
    /// as written, so they keep names only if they include `-g` / `--debuginfo`.
    /// `--enable-simd` is appended unless SIMD is already explicitly configured,
    /// since `worker-build` compiles `wasm32-unknown-unknown` with `+simd128`
    /// by default and `wasm-opt` otherwise rejects SIMD instructions.
    pub fn wasm_opt_args(&self) -> Option<Vec<String>> {
        let mut args = match self.wasm_opt.as_ref()? {
            CargoWasmPackProfileWasmOpt::Enabled(false) => return None,
            CargoWasmPackProfileWasmOpt::Enabled(true) => {
                vec!["-O".to_string(), "--debuginfo".to_string()]
            }
            CargoWasmPackProfileWasmOpt::ExplicitArgs(s) => s.clone(),
        };
        if !args
            .iter()
            .any(|arg| arg == "--enable-simd" || arg == "--disable-simd")
        {
            args.push("--enable-simd".to_string());
        }
        Some(args)
    }
}

struct NpmData {
    name: String,
    files: Vec<String>,
    dts_file: Option<String>,
    main: String,
    homepage: Option<String>, // https://docs.npmjs.com/files/package.json#homepage,
    keywords: Option<Vec<String>>, // https://docs.npmjs.com/files/package.json#keywords
}

#[doc(hidden)]
pub struct ManifestAndUnsedKeys {
    pub manifest: CargoManifest,
    pub unused_keys: BTreeSet<String>,
}

impl CrateData {
    /// Reads all metadata for the crate whose manifest is inside the directory
    /// specified by `path`.
    pub fn new(crate_path: &Path, out_name: Option<String>) -> Result<CrateData> {
        let manifest_path = crate_path.join("Cargo.toml");
        if !manifest_path.is_file() {
            bail!(
                "crate directory is missing a `Cargo.toml` file; is `{}` the \
                 wrong directory?",
                crate_path.display()
            )
        }

        let data = cargo_metadata::MetadataCommand::new()
            .manifest_path(&manifest_path)
            .exec()?;

        let manifest_and_keys = CrateData::parse_crate_data(&manifest_path)?;
        CrateData::warn_for_unused_keys(&manifest_and_keys);

        let manifest = manifest_and_keys.manifest;
        let current_idx = data
            .packages
            .iter()
            .position(|pkg| {
                pkg.name.as_ref() == manifest.package.name
                    && CrateData::is_same_path(pkg.manifest_path.as_std_path(), &manifest_path)
            })
            .ok_or_else(|| anyhow!("failed to find package in metadata"))?;

        Ok(CrateData {
            data,
            manifest,
            current_idx,
            out_name,
        })
    }

    fn is_same_path(path1: &Path, path2: &Path) -> bool {
        if let Ok(path1) = fs::canonicalize(path1) {
            if let Ok(path2) = fs::canonicalize(path2) {
                return path1 == path2;
            }
        }
        path1 == path2
    }

    /// Read the `manifest_path` file and deserializes it using the toml Deserializer.
    /// Returns a Result containing `ManifestAndUnsedKeys` which contains `CargoManifest`
    /// and a `BTreeSet<String>` containing the unused keys from the parsed file.
    ///
    /// # Errors
    /// Will return Err if the file (manifest_path) couldn't be read or
    /// if deserialize to `CargoManifest` fails.
    pub fn parse_crate_data(manifest_path: &Path) -> Result<ManifestAndUnsedKeys> {
        let manifest = fs::read_to_string(manifest_path)
            .with_context(|| anyhow!("failed to read: {}", manifest_path.display()))?;
        let manifest = toml::Deserializer::parse(&manifest)?;

        let mut unused_keys = BTreeSet::new();
        let levenshtein_threshold = 1;

        let manifest: CargoManifest = serde_ignored::deserialize(manifest, |path| {
            let path_string = path.to_string();

            if path_string.starts_with("package.metadata")
                && (path_string.contains("wasm-pack")
                    || levenshtein(WASM_PACK_METADATA_KEY, &path_string) <= levenshtein_threshold)
            {
                unused_keys.insert(path_string);
            }
        })
        .with_context(|| anyhow!("failed to parse manifest: {}", manifest_path.display()))?;

        Ok(ManifestAndUnsedKeys {
            manifest,
            unused_keys,
        })
    }

    /// Iterating through all the passed `unused_keys` and output
    /// a warning for each unknown key.
    pub fn warn_for_unused_keys(manifest_and_keys: &ManifestAndUnsedKeys) {
        manifest_and_keys.unused_keys.iter().for_each(|path| {
            PBAR.warn(&format!(
                "\"{path}\" is an unknown key and will be ignored. Please check your Cargo.toml."
            ));
        });
    }

    /// Get the configured profile.
    pub fn configured_profile(&self, profile: BuildProfile) -> &CargoWasmPackProfile {
        match profile {
            BuildProfile::Dev => &self.manifest.package.metadata.wasm_pack.profile.dev,
            BuildProfile::Profiling => &self.manifest.package.metadata.wasm_pack.profile.profiling,
            BuildProfile::Release => &self.manifest.package.metadata.wasm_pack.profile.release,
            BuildProfile::Custom(_) => &self.manifest.package.metadata.wasm_pack.profile.custom,
        }
    }

    /// Check that the crate the given path is properly configured.
    pub fn check_crate_config(&self) -> Result<()> {
        self.check_crate_type()?;
        Ok(())
    }

    /// Resolve the bin target linked by an emscripten build: `--bin NAME`, or
    /// the package's only bin target.
    pub fn resolve_bin_target(&self, bin: Option<&str>) -> Result<String> {
        let pkg = self.pkg();
        // Cargo links every crate type of a lib target when building a bin
        // that depends on it, and a cdylib link is a PIC shared object emcc
        // cannot produce from a static Rust build.
        if pkg
            .targets
            .iter()
            .any(|t| t.crate_types.contains(&CrateType::CDyLib))
        {
            bail!(
                "crate-type cdylib cannot be linked for wasm32-unknown-emscripten. \
                 Use `crate-type = [\"rlib\"]` in [lib], or move the handlers into the bin target."
            );
        }
        let bins: Vec<&str> = pkg
            .targets
            .iter()
            .filter(|t| t.kind.contains(&TargetKind::Bin))
            .map(|t| t.name.as_str())
            .collect();
        match (bin, bins.as_slice()) {
            (Some(name), _) if bins.contains(&name) => Ok(name.to_string()),
            (Some(name), _) => bail!("No bin target named `{name}` in this package"),
            (None, [only]) => Ok(only.to_string()),
            (None, []) => bail!(
                "An emscripten build links a bin target: emcc runs wasm-bindgen over the \
                 linked program. Add src/main.rs with your handlers and an empty `fn main() {{}}`, \
                 or alongside an rlib lib:\n\n\
                 use {} as _;\n\
                 fn main() {{}}",
                self.crate_name()
            ),
            (None, _) => bail!(
                "Multiple bin targets found ({}); select one with --bin NAME",
                bins.join(", ")
            ),
        }
    }

    fn check_crate_type(&self) -> Result<()> {
        let pkg = &self.data.packages[self.current_idx];
        let any_cdylib = pkg
            .targets
            .iter()
            .filter(|target| target.kind.contains(&TargetKind::CDyLib))
            .any(|target| target.crate_types.contains(&CrateType::CDyLib));
        if any_cdylib {
            return Ok(());
        }
        bail!(
            "crate-type must be cdylib to compile to wasm32-unknown-unknown. Add the following to your \
             Cargo.toml file:\n\n\
             [lib]\n\
             crate-type = [\"cdylib\", \"rlib\"]"
        )
    }

    fn pkg(&self) -> &cargo_metadata::Package {
        &self.data.packages[self.current_idx]
    }

    /// Whether the `worker` crate resolves with its `experimental_tokio` feature.
    pub fn worker_tokio_feature(&self) -> bool {
        let Some(resolve) = &self.data.resolve else {
            return false;
        };
        resolve.nodes.iter().any(|node| {
            self.data[&node.id].name.as_ref() == "worker"
                && node
                    .features
                    .iter()
                    .any(|f| f.as_str() == "experimental_tokio")
        })
    }

    /// Get the crate name for the crate at the given path.
    pub fn crate_name(&self) -> String {
        let pkg = self.pkg();
        match pkg
            .targets
            .iter()
            .find(|t| t.kind.contains(&TargetKind::CDyLib))
        {
            Some(lib) => lib.name.replace("-", "_"),
            None => pkg.name.replace("-", "_"),
        }
    }

    /// Get the prefix for output file names
    pub fn name_prefix(&self) -> String {
        match &self.out_name {
            Some(value) => value.clone(),
            None => self.crate_name(),
        }
    }

    /// Get the license for the crate at the given path.
    pub fn crate_license(&self) -> &Option<String> {
        &self.pkg().license
    }

    /// Get the license file path for the crate at the given path.
    pub fn crate_license_file(&self) -> Option<String> {
        self.pkg()
            .license_file
            .clone()
            .map(|license_file| license_file.into_string())
    }

    /// Returns the root directory of this project's Cargo workspace.
    pub fn workspace_root(&self) -> &Path {
        Path::new(&self.data.workspace_root)
    }

    /// Returns the path to this project's target directory where artifacts are
    /// located after a cargo build.
    pub fn target_directory(&self) -> &Path {
        Path::new(&self.data.target_directory)
    }

    /// Generate a package.json file inside in `./pkg`.
    pub fn write_package_json(
        &self,
        out_dir: &Path,
        scope: &Option<String>,
        disable_dts: bool,
    ) -> Result<()> {
        let pkg_file_path = out_dir.join("package.json");
        // Check if a `package.json` was already generated by wasm-bindgen, if so
        // we merge the NPM dependencies already specified in it.
        let existing_deps = if pkg_file_path.exists() {
            let contents = fs::read_to_string(&pkg_file_path)
                .with_context(|| format!("Failed to read {}", pkg_file_path.display()))?;
            wasm_bindgen_npm_dependencies(&contents)
                .with_context(|| format!("Failed to parse {}", pkg_file_path.display()))?
        } else {
            None
        };
        let npm_data = self.to_esmodules(scope, disable_dts, existing_deps, out_dir);
        let npm_json = serde_json::to_string_pretty(&npm_data)?;

        fs::write(&pkg_file_path, npm_json)
            .with_context(|| anyhow!("failed to write: {}", pkg_file_path.display()))?;
        Ok(())
    }

    fn npm_data(
        &self,
        scope: &Option<String>,
        add_js_bg_to_package_json: bool,
        disable_dts: bool,
        out_dir: &Path,
    ) -> NpmData {
        let name_prefix = self.name_prefix();
        let wasm_file = format!("{name_prefix}_bg.wasm");
        let js_file = format!("{name_prefix}.js");
        let mut files = vec![wasm_file];

        files.push(js_file.clone());
        if add_js_bg_to_package_json {
            let js_bg_file = format!("{name_prefix}_bg.js");
            files.push(js_bg_file);
        }

        let pkg = &self.data.packages[self.current_idx];
        let npm_name = match scope {
            Some(s) => format!("@{}/{}", s, pkg.name),
            None => pkg.name.clone().as_ref().to_owned(),
        };

        let dts_file = if !disable_dts {
            let file = format!("{name_prefix}.d.ts");
            files.push(file.to_string());
            Some(file)
        } else {
            None
        };

        let keywords = if !pkg.keywords.is_empty() {
            Some(pkg.keywords.clone())
        } else {
            None
        };

        if let Ok(entries) = fs::read_dir(out_dir) {
            let file_names = entries
                .filter_map(|e| e.ok())
                .filter(|e| e.metadata().map(|m| m.is_file()).unwrap_or(false))
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|f| f.starts_with("LICENSE"))
                .filter(|f| f != "LICENSE");
            for file_name in file_names {
                files.push(file_name);
            }
        }

        NpmData {
            name: npm_name,
            dts_file,
            files,
            main: js_file,
            homepage: self.pkg().homepage.clone(),
            keywords,
        }
    }

    fn license(&self) -> Option<String> {
        self.crate_license().clone().or_else(|| {
            self.crate_license_file().clone().map(|file| {
                // When license is written in file: https://docs.npmjs.com/files/package.json#license
                format!("SEE LICENSE IN {file}")
            })
        })
    }

    fn to_esmodules(
        &self,
        scope: &Option<String>,
        disable_dts: bool,
        dependencies: Option<BTreeMap<String, String>>,
        out_dir: &Path,
    ) -> ESModulesPackage {
        let data = self.npm_data(scope, true, disable_dts, out_dir);
        let pkg = &self.data.packages[self.current_idx];

        ESModulesPackage {
            name: data.name,
            ty: "module".into(),
            collaborators: pkg.authors.clone(),
            description: self.pkg().description.clone(),
            version: pkg.version.to_string(),
            license: self.license(),
            repository: self.pkg().repository.clone().map(|repo_url| Repository {
                ty: "git".to_string(),
                url: repo_url,
            }),
            files: data.files,
            main: data.main.clone(),
            homepage: data.homepage,
            types: data.dts_file,
            side_effects: vec![format!("./{}", data.main), "./snippets/*".to_owned()],
            keywords: data.keywords,
            dependencies,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_wasm_bindgen_package_json_dependencies() {
        let deps = wasm_bindgen_npm_dependencies(r#"{"dependencies": {"demo-pad": "^1.0.0"}}"#)
            .unwrap()
            .unwrap();
        assert_eq!(deps.len(), 1);
        assert_eq!(deps["demo-pad"], "^1.0.0");
    }

    #[test]
    fn ignores_node_module_package_json_without_dependencies() {
        let deps =
            wasm_bindgen_npm_dependencies(r#"{"type": "module", "dependencies": {}}"#).unwrap();
        assert!(deps.is_none());
    }

    #[test]
    fn default_profile_wasm_opt_args() {
        let profiles = CargoWasmPackProfiles::default();
        assert_eq!(profiles.dev.wasm_opt_args(), None);
        assert_eq!(
            profiles.release.wasm_opt_args(),
            Some(vec![
                "-O".to_string(),
                "--debuginfo".to_string(),
                "--enable-simd".to_string(),
            ])
        );
        assert_eq!(
            profiles.profiling.wasm_opt_args(),
            Some(vec![
                "-O3".to_string(),
                "--debuginfo".to_string(),
                "--enable-simd".to_string(),
            ])
        );
        assert_eq!(
            profiles.custom.wasm_opt_args(),
            Some(vec![
                "-O".to_string(),
                "--debuginfo".to_string(),
                "--enable-simd".to_string(),
            ])
        );
    }

    #[test]
    fn explicit_wasm_opt_args_and_overrides() {
        let disabled: CargoWasmPackProfile = toml::from_str("wasm-opt = false").unwrap();
        assert_eq!(disabled.wasm_opt_args(), None);

        let custom: CargoWasmPackProfile = toml::from_str(r#"wasm-opt = ["-O2"]"#).unwrap();
        assert_eq!(
            custom.wasm_opt_args(),
            Some(vec!["-O2".to_string(), "--enable-simd".to_string()])
        );

        let already_simd: CargoWasmPackProfile =
            toml::from_str(r#"wasm-opt = ["-O3", "--enable-simd"]"#).unwrap();
        assert_eq!(
            already_simd.wasm_opt_args(),
            Some(vec!["-O3".to_string(), "--enable-simd".to_string()])
        );

        let opt_out_simd: CargoWasmPackProfile =
            toml::from_str(r#"wasm-opt = ["-O", "--disable-simd"]"#).unwrap();
        assert_eq!(
            opt_out_simd.wasm_opt_args(),
            Some(vec!["-O".to_string(), "--disable-simd".to_string()])
        );

        let profiles: CargoWasmPackProfiles = toml::from_str(
            r#"
            [profiling]
            wasm-opt = false
            [release]
            wasm-opt = ["-O3"]
            "#,
        )
        .unwrap();
        assert_eq!(profiles.profiling.wasm_opt_args(), None);
        assert_eq!(
            profiles.release.wasm_opt_args(),
            Some(vec!["-O3".to_string(), "--enable-simd".to_string()])
        );
    }
}

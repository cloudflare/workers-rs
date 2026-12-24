use std::sync::LazyLock;

macro_rules! version {
    ($v:expr) => {
        LazyLock::new(|| semver::Version::parse($v).unwrap())
    };
}

// Named in dependency errors only: builds run the CLI matching the project's Cargo.lock
pub(crate) static LATEST_WASM_BINDGEN_VERSION: LazyLock<semver::Version> = version!("0.2.131");
// Current build toolchain, always used exactly for builds, unless overridden by {}_BIN env vars
// Binaryen published version_134's binaries under the tag version_134.a.
pub(crate) static CUR_WASM_OPT_VERSION: &str = "134.a";
// An emscripten-releases build of Emscripten main (3619a4ccc0ca), installed with
// the emsdk release below. Pending the release after 7.0.5, for the promise
// hostname lookup of emscripten-core/emscripten#27881.
pub(crate) static CUR_EMSCRIPTEN_VERSION: &str = "de77a304c2ec41611340552750bceac25b2fa00d";
pub(crate) static CUR_EMSDK_VERSION: &str = "7.0.5";

// Minimum required libraries, validated before build
pub(crate) static MIN_WASM_BINDGEN_LIB_VERSION: LazyLock<semver::Version> = version!("0.2.122");
// First release whose --keep-debug output binaryen accepts (wasm-bindgen/wasm-bindgen#5328)
pub(crate) static MIN_EMSCRIPTEN_DEBUG_WASM_BINDGEN_VERSION: LazyLock<semver::Version> =
    version!("0.2.129");
// First release with `--source-map` (wasm-bindgen/wasm-bindgen#5495)
pub(crate) static MIN_SOURCE_MAP_WASM_BINDGEN_VERSION: LazyLock<semver::Version> =
    version!("0.2.131");
// First release with `--experimental-pre-init`. Not released yet: a
// placeholder until the wasm-bindgen change lands.
pub(crate) static MIN_PRE_INIT_WASM_BINDGEN_VERSION: LazyLock<semver::Version> =
    version!("0.2.131");
pub(crate) static MIN_RUSTC_VERSION: LazyLock<semver::Version> = version!("1.77.0"); // workers-rs MSRV

pub(crate) static MIN_WORKER_LIB_VERSION: LazyLock<semver::Version> = version!(&format!(
    "{}.0",
    env!("CARGO_PKG_VERSION")
        .split('.')
        .collect::<Vec<&str>>()
        .split_last()
        .unwrap()
        .1
        .join(".")
));
pub(crate) static CUR_WORKER_VERSION: LazyLock<semver::Version> =
    version!(env!("CARGO_PKG_VERSION"));

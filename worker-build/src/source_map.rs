//! Wasm source maps, which wasm-bindgen writes beside its output with
//! `--source-map`, or emcc beside the linked module with `-gsource-map`.

use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{anyhow, bail, Context, Result};
use path_clean::PathClean;

use crate::wasm_util::{
    append_u32_leb128, append_wasm_name, ensure_wasm_header, read_u32_leb128, read_wasm_name,
};

const SOURCE_MAPPING_URL: &str = "sourceMappingURL";

/// The byte range of the custom section called `name`, if the module has one.
pub(crate) fn custom_section(wasm: &[u8], name: &str) -> Result<Option<Range<usize>>> {
    let mut pos = 0;
    ensure_wasm_header(wasm, &mut pos)?;
    while pos < wasm.len() {
        let start = pos;
        let id = wasm[pos];
        pos += 1;
        let len = read_u32_leb128(wasm, &mut pos)? as usize;
        let end = pos
            .checked_add(len)
            .filter(|end| *end <= wasm.len())
            .ok_or_else(|| anyhow!("invalid wasm section length"))?;
        if id == 0 && read_wasm_name(wasm, &mut pos, end)? == name {
            return Ok(Some(start..end));
        }
        pos = end;
    }
    Ok(None)
}

/// Point the module's `sourceMappingURL` custom section at `url`, replacing
/// the one it has or appending one.
pub(crate) fn set_source_mapping_url(wasm: &[u8], url: &str) -> Result<Vec<u8>> {
    let mut payload = Vec::new();
    append_wasm_name(&mut payload, SOURCE_MAPPING_URL)?;
    append_wasm_name(&mut payload, url)?;
    let mut section = vec![0];
    append_u32_leb128(&mut section, payload.len().try_into()?);
    section.extend_from_slice(&payload);

    let mut output = Vec::with_capacity(wasm.len() + section.len());
    match custom_section(wasm, SOURCE_MAPPING_URL)? {
        Some(range) => {
            output.extend_from_slice(&wasm[..range.start]);
            output.extend_from_slice(&section);
            output.extend_from_slice(&wasm[range.end..]);
        }
        None => {
            output.extend_from_slice(wasm);
            output.extend_from_slice(&section);
        }
    }
    Ok(output)
}

/// V8's limit on the functions in a module (`kV8MaxWasmFunctions`); a module
/// with more can't run.
const MAX_FUNCTIONS: usize = 1_000_000;

/// The names in the function-names subsection of the module's `name`
/// section, by function index: `""` for functions without one, up to the
/// highest named index. Empty when the module has no `name` section.
pub(crate) fn function_names(wasm: &[u8]) -> Result<Vec<String>> {
    let mut names = Vec::new();
    let Some(section) = custom_section(wasm, "name")? else {
        return Ok(names);
    };
    let wasm = &wasm[..section.end];
    let mut pos = section.start + 1;
    read_u32_leb128(wasm, &mut pos)?;
    read_wasm_name(wasm, &mut pos, section.end)?;
    while pos < section.end {
        let id = wasm[pos];
        pos += 1;
        let len = read_u32_leb128(wasm, &mut pos)? as usize;
        let end = pos
            .checked_add(len)
            .filter(|end| *end <= section.end)
            .ok_or_else(|| anyhow!("invalid name subsection length"))?;
        if id == 1 {
            let subsection = &wasm[..end];
            for _ in 0..read_u32_leb128(subsection, &mut pos)? {
                let index = read_u32_leb128(subsection, &mut pos)? as usize;
                if index >= MAX_FUNCTIONS {
                    bail!("function index {index} in the name section is out of range");
                }
                let name = read_wasm_name(subsection, &mut pos, end)?;
                if index >= names.len() {
                    names.resize(index + 1, String::new());
                }
                names[index] = name.to_string();
            }
        }
        pos = end;
    }
    Ok(names)
}

/// The module without its custom section called `name`.
pub(crate) fn remove_custom_section(wasm: &[u8], name: &str) -> Result<Vec<u8>> {
    Ok(match custom_section(wasm, name)? {
        Some(range) => [&wasm[..range.start], &wasm[range.end..]].concat(),
        None => wasm.to_vec(),
    })
}

/// The module without its `sourceMappingURL` custom section.
pub(crate) fn remove_source_mapping_url(wasm: &[u8]) -> Result<Vec<u8>> {
    remove_custom_section(wasm, SOURCE_MAPPING_URL)
}

fn non_empty(json: &str, field: &str) -> Result<bool> {
    let map: serde_json::Value = serde_json::from_str(json)?;
    Ok(map[field].as_array().is_some_and(|a| !a.is_empty()))
}

/// Whether a map names any source, which it doesn't for a module without
/// DWARF line tables.
pub(crate) fn has_sources(json: &str) -> Result<bool> {
    non_empty(json, "sources")
}

/// Whether a map has generated ranges, the part of its scopes that
/// optimizers must update and may drop instead.
pub(crate) fn has_ranges(json: &str) -> Result<bool> {
    non_empty(json, "ranges")
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Read a base64 VLQ from `s` at `pos`, without interpreting a sign bit.
fn read_vlq(s: &[u8], pos: &mut usize) -> Result<u64> {
    let mut value = 0u64;
    let mut shift = 0;
    loop {
        let digit = s
            .get(*pos)
            .and_then(|c| BASE64.iter().position(|b| b == c))
            .ok_or_else(|| anyhow!("invalid VLQ in source map"))? as u64;
        *pos += 1;
        if shift > 58 {
            bail!("VLQ overflow in source map");
        }
        value |= (digit & 31) << shift;
        if digit & 32 == 0 {
            return Ok(value);
        }
        shift += 5;
    }
}

fn append_vlq(out: &mut String, mut rest: u64) {
    loop {
        let digit = (rest & 31) as usize;
        rest >>= 5;
        out.push(BASE64[digit | if rest > 0 { 32 } else { 0 }] as char);
        if rest == 0 {
            return;
        }
    }
}

/// `field` with its first value, an absolute offset, moved by `shift`.
/// `signed` VLQs carry a sign bit, as `mappings`' do. Columns after it are
/// relative and stay.
fn shift_first(field: &str, skip: usize, signed: bool, shift: i64) -> Result<String> {
    let bytes = field.as_bytes();
    let mut pos = skip;
    let raw = read_vlq(bytes, &mut pos)?;
    let value = if signed {
        let magnitude = (raw >> 1) as i64;
        if raw & 1 == 1 {
            -magnitude
        } else {
            magnitude
        }
    } else {
        raw as i64
    };
    let moved = value
        .checked_add(shift)
        .filter(|v| *v >= 0)
        .ok_or_else(|| anyhow!("source map offset out of range"))?;
    let mut out = field[..skip].to_string();
    append_vlq(
        &mut out,
        if signed {
            (moved as u64) << 1
        } else {
            moved as u64
        },
    );
    out.push_str(&field[pos..]);
    Ok(out)
}

/// The map of a module whose code moved by `shift` bytes. Wasm maps have one
/// generated line, whose columns are offsets in the module: the first of
/// `mappings`, and the start of each top-level generated range, are
/// absolute and the rest relative to them.
pub(crate) fn shift_offsets(json: &str, shift: i64) -> Result<String> {
    let mut map: serde_json::Value = serde_json::from_str(json)?;
    if shift == 0 {
        return Ok(json.to_string());
    }
    if let Some(mappings) = map.get_mut("mappings") {
        let text = mappings.as_str().unwrap_or_default();
        if text.contains(';') {
            bail!("a Wasm source map has one line of mappings");
        }
        if !text.is_empty() {
            *mappings = shift_first(text, 0, true, shift)?.into();
        }
    }
    if let Some(ranges) = map.get_mut("ranges").and_then(|r| r.as_array_mut()) {
        for range in ranges.iter_mut() {
            let Some(text) = range.as_str().filter(|t| !t.is_empty()) else {
                continue;
            };
            // `E`, the range's flags, then its start.
            if !text.starts_with('E') {
                bail!("a generated range starts with `E`");
            }
            let mut pos = 1;
            read_vlq(text.as_bytes(), &mut pos)?;
            *range = shift_first(text, pos, false, shift)?.into();
        }
    }
    Ok(serde_json::to_string(&map)?)
}

/// The source map field that holds the module's function names: entry `i`
/// names the function V8 reports as `wasm-function[i]`.
const FUNCTION_NAMES_FIELD: &str = "x_cloudflare_wasm_function_names";

/// Write `function_names` to the map's `FUNCTION_NAMES_FIELD`.
fn add_function_names(json: &str, function_names: Vec<String>) -> Result<String> {
    let mut map: serde_json::Value = serde_json::from_str(json)?;
    map.as_object_mut()
        .ok_or_else(|| anyhow!("source map is not a JSON object"))?
        .insert(FUNCTION_NAMES_FIELD.into(), function_names.into());
    Ok(serde_json::to_string(&map)?)
}

/// The map with the module's function names added, and the module, without
/// its `name` section if `strip`. Fails if the names can't go into the map,
/// so that the caller ships the module with them.
pub(crate) fn move_function_names(
    json: &str,
    wasm: &[u8],
    strip: bool,
) -> Result<(String, Vec<u8>)> {
    let names = function_names(wasm)?;
    let json = if names.is_empty() {
        json.to_string()
    } else {
        add_function_names(json, names)?
    };
    // The name section follows the code section, so removing it doesn't
    // move the offsets the map refers to.
    let wasm = if strip {
        remove_custom_section(wasm, "name")?
    } else {
        wasm.to_vec()
    };
    Ok((json, wasm))
}

/// The map emcc wrote for `wasm_name` in one of the directories cargo links
/// into, picking the link whose module is the one cargo uplifted as `wasm`.
pub(crate) fn find_link_map(
    link_dirs: impl IntoIterator<Item = PathBuf>,
    wasm_name: &str,
    wasm: &[u8],
) -> Option<PathBuf> {
    link_dirs.into_iter().find_map(|dir| {
        let map = dir.join(format!("{wasm_name}.map"));
        (map.is_file() && fs::read(dir.join(wasm_name)).ok().as_deref() == Some(wasm))
            .then_some(map)
    })
}

/// A source map moved out of the link directory.
pub(crate) struct RelocatedMap {
    pub json: String,
    /// Some source lies inside the crate directory, i.e. the crate was built
    /// with line tables rather than only the precompiled standard library.
    pub has_crate_sources: bool,
}

/// The directories that determine how a relocated map names its sources.
pub(crate) struct SourceRoots {
    /// The crate being built.
    pub crate_dir: PathBuf,
    /// Sources in the workspace become relative to its root.
    pub workspace_root: PathBuf,
    /// Registry sources under here become `<crate>-<version>/…`, and git
    /// sources drop the `git/checkouts/` prefix.
    pub cargo_home: Option<PathBuf>,
    /// Sources in the toolchain's `rust-src` component become
    /// `/rustc/<commit-hash>/…`, as rustc names the precompiled standard
    /// library's.
    pub rust_src: Option<RustSrc>,
}

/// The `rust-src` component of a toolchain. With it installed, rustc names
/// the standard library code it compiles into a crate, and all of it with
/// `-Z build-std`, by its path there.
pub(crate) struct RustSrc {
    /// `rustc -vV`'s `commit-hash`.
    pub commit_hash: String,
    /// `<sysroot>/lib/rustlib/src/rust`.
    pub dir: PathBuf,
}

/// The `rust-src` component of the toolchain that builds in `dir`, or of
/// nightly.
pub(crate) fn rust_src(dir: &Path, nightly: bool) -> Option<RustSrc> {
    let rustc = |args: &[&str]| {
        let mut cmd = Command::new("rustc");
        if nightly {
            cmd.arg("+nightly");
        }
        let output = cmd.current_dir(dir).args(args).output().ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8(output.stdout).ok())?
    };
    let sysroot = PathBuf::from(rustc(&["--print", "sysroot"])?.trim());
    rust_src_in(&sysroot, &rustc(&["-vV"])?)
}

/// The `rust-src` component in `sysroot`, of the rustc whose `-vV` printed
/// `version`, if it was installed from that rustc's release, so its commit
/// is the one `version` names. A locally built toolchain's `rust-src` links
/// to its checkout instead, and its commit can be unknown.
fn rust_src_in(sysroot: &Path, version: &str) -> Option<RustSrc> {
    let commit_hash = version
        .lines()
        .find_map(|line| line.strip_prefix("commit-hash: "))?
        .trim();
    if commit_hash.is_empty() || !commit_hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let rustlib = sysroot.join("lib/rustlib");
    rustlib
        .join("manifest-rust-src")
        .is_file()
        .then(|| RustSrc {
            commit_hash: commit_hash.to_string(),
            dir: rustlib.join("src/rust"),
        })
}

/// `$CARGO_HOME`, or `~/.cargo` when it is not set.
pub(crate) fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs_next::home_dir().map(|home| home.join(".cargo")))
}

/// `path` relative to `dir`, comparing against `dir` as given and canonical.
fn strip_dir<'a>(path: &'a Path, dir: &Path) -> Option<&'a Path> {
    path.strip_prefix(dir.clean()).ok().or_else(|| {
        let canonical = dir.canonicalize().ok()?;
        path.strip_prefix(canonical).ok()
    })
}

/// How the map names `path`, so it carries no machine-specific directories
/// for the workspace, Cargo's dependency sources and the standard library.
fn relocate_source(path: &Path, roots: &SourceRoots) -> PathBuf {
    if let Some(rust_src) = &roots.rust_src {
        if let Some(relative) = strip_dir(path, &rust_src.dir) {
            return Path::new("/rustc")
                .join(&rust_src.commit_hash)
                .join(relative);
        }
    }
    if let Some(relative) = strip_dir(path, &roots.workspace_root) {
        return relative.to_path_buf();
    }
    if let Some(cargo_home) = &roots.cargo_home {
        if let Some(relative) = strip_dir(path, &cargo_home.join("registry/src")) {
            // Drop the registry's directory, e.g. `index.crates.io-<hash>`.
            return relative.components().skip(1).collect();
        }
        if let Some(relative) = strip_dir(path, &cargo_home.join("git/checkouts")) {
            return relative.to_path_buf();
        }
    }
    path.to_path_buf()
}

/// A map's `source` as a path, relative to `link_dir` if it is relative. One
/// with a root but no drive, such as the precompiled standard library's
/// `/rustc/<commit-hash>/…`, stays as it is: on Windows, joining it would put
/// it on `link_dir`'s drive.
fn source_path(source: &str, link_dir: &Path) -> PathBuf {
    if source.starts_with(['/', '\\']) {
        Path::new(source).clean()
    } else {
        link_dir.join(source).clean()
    }
}

/// The text of the source at `path`, or `None` if it can't be read. The
/// standard library's `/rustc/<commit-hash>/…` comes from `rust_src`, only
/// if that is the same commit, so the text matches the lines. Its vendored
/// crates, `/rust/deps/<crate>-<version>/…`, come from `rust_src`'s
/// `library/vendor`, whose versioned directory pins the text.
fn source_text(path: &Path, rust_src: Option<&RustSrc>) -> Option<String> {
    if let Ok(path) = path.strip_prefix("/rustc") {
        let mut parts = path.components();
        let hash = parts.next()?.as_os_str();
        let rust_src = rust_src.filter(|src| hash == src.commit_hash.as_str())?;
        return fs::read_to_string(rust_src.dir.join(parts.as_path())).ok();
    }
    if let Ok(path) = path.strip_prefix("/rust/deps") {
        let vendor = rust_src?.dir.join("library/vendor");
        return fs::read_to_string(vendor.join(path)).ok();
    }
    fs::read_to_string(path).ok()
}

/// Rewrite a map, whose relative sources are relative to `link_dir`, for use
/// under the name `file`, naming its sources as `relocate_source` does. With
/// `texts`, the map embeds each source's text, read from its path before
/// renaming, in `sourcesContent`.
pub(crate) fn relocate_map(
    json: &str,
    link_dir: &Path,
    roots: &SourceRoots,
    file: &str,
    texts: bool,
) -> Result<RelocatedMap> {
    let mut map: serde_json::Value =
        serde_json::from_str(json).context("Failed to parse the source map")?;
    let obj = map
        .as_object_mut()
        .ok_or_else(|| anyhow!("source map is not a JSON object"))?;
    let sources = obj
        .get_mut("sources")
        .and_then(|s| s.as_array_mut())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("source map has no sources"))?;

    let mut has_crate_sources = false;
    let mut contents = Vec::new();
    for source in sources.iter_mut() {
        let Some(path) = source.as_str() else {
            contents.push(None);
            continue;
        };
        let path = source_path(path, link_dir);
        has_crate_sources |= strip_dir(&path, &roots.crate_dir).is_some();
        if texts {
            contents.push(source_text(&path, roots.rust_src.as_ref()));
        }
        *source = relocate_source(&path, roots)
            .to_string_lossy()
            .replace('\\', "/")
            .into();
    }
    if texts {
        obj.insert("sourcesContent".into(), contents.into());
    }
    obj.insert("file".into(), file.into());

    Ok(RelocatedMap {
        json: serde_json::to_string(&map)?,
        has_crate_sources,
    })
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_shift_offsets() {
        // `gB` is 16, `kB` 18: only the first column moves.
        let json = r#"{"version":3,"sources":["a.rs"],"names":[],"mappings":"gBAAA,CAAC","ranges":["EGgBAA,FC","EAkB,FA"]}"#;
        let moved: serde_json::Value =
            serde_json::from_str(&shift_offsets(json, 2).unwrap()).unwrap();
        assert_eq!(moved["mappings"], "kBAAA,CAAC");
        // Unsigned starts, after the flags: `gB` is 32, `kB` 36.
        assert_eq!(moved["ranges"], serde_json::json!(["EGiBAA,FC", "EAmB,FA"]));
        let back = shift_offsets(&shift_offsets(json, 40).unwrap(), -40).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&back).unwrap(),
            serde_json::from_str::<serde_json::Value>(json).unwrap()
        );
        assert_eq!(shift_offsets(json, 0).unwrap(), json);
        assert!(shift_offsets(json, -100).is_err());
        let empty = r#"{"mappings":"","names":[],"sources":[],"version":3}"#;
        assert_eq!(shift_offsets(empty, 5).unwrap(), empty);
    }

    #[test]
    fn test_vlq_round_trip() {
        for value in [0u64, 1, 15, 16, 31, 32, 1023, 1 << 20, u32::MAX as u64] {
            let mut s = String::new();
            append_vlq(&mut s, value);
            let mut pos = 0;
            assert_eq!(read_vlq(s.as_bytes(), &mut pos).unwrap(), value);
            assert_eq!(pos, s.len());
        }
    }

    /// A module with a type, a function and a code section, then `custom`.
    fn module(custom: &[(&str, &[u8])]) -> Vec<u8> {
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        wasm.extend_from_slice(&[1, 4, 1, 0x60, 0, 0]);
        wasm.extend_from_slice(&[3, 2, 1, 0]);
        wasm.extend_from_slice(&[10, 4, 1, 2, 0, 0x0b]);
        for (name, content) in custom {
            let mut payload = Vec::new();
            append_wasm_name(&mut payload, name).unwrap();
            payload.extend_from_slice(content);
            wasm.push(0);
            append_u32_leb128(&mut wasm, payload.len() as u32);
            wasm.extend_from_slice(&payload);
        }
        wasm
    }

    fn url_of(wasm: &[u8]) -> String {
        let section = custom_section(wasm, SOURCE_MAPPING_URL).unwrap().unwrap();
        let mut pos = section.start + 1;
        read_u32_leb128(wasm, &mut pos).unwrap();
        read_wasm_name(wasm, &mut pos, section.end).unwrap();
        read_wasm_name(wasm, &mut pos, section.end)
            .unwrap()
            .to_string()
    }

    #[test]
    fn test_set_source_mapping_url_replaces_in_place() {
        let wasm = module(&[
            (SOURCE_MAPPING_URL, b"\x0femscripten.wasm.map"),
            ("name", b"\0"),
        ]);
        let updated = set_source_mapping_url(&wasm, "index_bg.wasm.map").unwrap();
        assert_eq!(url_of(&updated), "index_bg.wasm.map");
        // The replaced section stays before `name`, and everything before it is unchanged.
        let url = custom_section(&updated, SOURCE_MAPPING_URL)
            .unwrap()
            .unwrap();
        let name = custom_section(&updated, "name").unwrap().unwrap();
        assert_eq!(url.end, name.start);
        assert_eq!(updated[..24], wasm[..24]);
    }

    #[test]
    fn test_remove_source_mapping_url() {
        let wasm = module(&[(SOURCE_MAPPING_URL, b"\x07old.map"), ("name", b"\0")]);
        let removed = remove_source_mapping_url(&wasm).unwrap();
        assert_eq!(removed, module(&[("name", b"\0")]));
        assert_eq!(remove_source_mapping_url(&removed).unwrap(), removed);
    }

    #[test]
    fn test_has_sources_and_ranges() {
        let empty =
            r#"{"version":3,"sources":[],"names":[],"mappings":"","scopes":[],"ranges":[]}"#;
        assert!(!has_sources(empty).unwrap() && !has_ranges(empty).unwrap());
        let full = r#"{"version":3,"sources":["a.rs"],"names":[],"mappings":"gBAAA","scopes":[null],"ranges":["EAgB,FC"]}"#;
        assert!(has_sources(full).unwrap() && has_ranges(full).unwrap());
        // What a wasm-opt without Scopes support writes.
        assert!(
            !has_ranges(r#"{"version":3,"sources":["a.rs"],"names":[],"mappings":"gBAAA"}"#)
                .unwrap()
        );
        // A map that isn't JSON is an error, not a map without sources.
        assert!(has_sources("{").is_err() && has_ranges("{").is_err());
    }

    #[test]
    fn test_set_source_mapping_url_appends() {
        let wasm = module(&[]);
        let updated = set_source_mapping_url(&wasm, "index_bg.wasm.map").unwrap();
        assert_eq!(url_of(&updated), "index_bg.wasm.map");
        assert!(updated.starts_with(&wasm));
    }

    /// A `name` section's content holding `subsections`.
    fn name_section(subsections: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let mut content = Vec::new();
        for (id, subsection) in subsections {
            content.push(*id);
            append_u32_leb128(&mut content, subsection.len() as u32);
            content.extend_from_slice(subsection);
        }
        content
    }

    /// A name map, as in the function-names subsection.
    fn name_map(names: &[(u32, &str)]) -> Vec<u8> {
        let mut map = Vec::new();
        append_u32_leb128(&mut map, names.len() as u32);
        for (index, name) in names {
            append_u32_leb128(&mut map, *index);
            append_wasm_name(&mut map, name).unwrap();
        }
        map
    }

    #[test]
    fn test_function_names() {
        let names = name_section(&[
            (0, b"\x03mod".to_vec()),
            (1, name_map(&[(1, "a"), (3, "b::c"), (130, "d")])),
            (2, b"\x01\x01\x01\x00\x01x".to_vec()),
        ]);
        let mut expected = vec![""; 131];
        expected[1] = "a";
        expected[3] = "b::c";
        expected[130] = "d";
        assert_eq!(
            function_names(&module(&[("producers", b"\0"), ("name", &names)])).unwrap(),
            expected
        );
    }

    #[test]
    fn test_function_names_with_import() {
        // Imports come first in the function index space.
        let mut wasm = module(&[(
            "name",
            &name_section(&[(1, name_map(&[(0, "imported"), (1, "defined")]))]),
        )]);
        wasm.splice(14..14, *b"\x02\x07\x01\x01m\x01f\x00\x00");
        assert_eq!(function_names(&wasm).unwrap(), ["imported", "defined"]);
    }

    #[test]
    fn test_function_names_empty() {
        assert!(function_names(&module(&[])).unwrap().is_empty());
        assert!(function_names(&module(&[("name", b"")]))
            .unwrap()
            .is_empty());
        let module_name_only = name_section(&[(0, b"\x03mod".to_vec())]);
        assert!(function_names(&module(&[("name", &module_name_only)]))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn test_function_names_rejects_invalid_utf8() {
        let mut map = name_map(&[(0, "a")]);
        *map.last_mut().unwrap() = 0xff;
        assert!(function_names(&module(&[("name", &name_section(&[(1, map)]))])).is_err());
    }

    #[test]
    fn test_function_names_rejects_malformed() {
        let after = ("producers", &b"\0"[..]);
        for subsection in [
            // Index 0xffffffff.
            b"\x01\xff\xff\xff\xff\x0f\x00".to_vec(),
            // A name longer than the subsection.
            b"\x01\x00\x05a".to_vec(),
            // A count cut off by the end of the subsection.
            b"\x80".to_vec(),
        ] {
            let names = name_section(&[(1, subsection), (2, b"\x00".to_vec())]);
            assert!(function_names(&module(&[("name", &names), after])).is_err());
        }
    }

    #[test]
    fn test_add_function_names() {
        // `names` keeps its own meaning, whatever it holds.
        let json =
            r#"{"version":3,"file":"x.wasm","sources":["a.rs"],"names":["x"],"mappings":"gBAAAA"}"#;
        let updated = add_function_names(json, vec!["".into(), "f".into()]).unwrap();
        let mut expected: serde_json::Value = serde_json::from_str(json).unwrap();
        expected[FUNCTION_NAMES_FIELD] = serde_json::json!(["", "f"]);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&updated).unwrap(),
            expected
        );
    }

    const MAP: &str = r#"{"version":3,"sources":["a.rs"],"names":[],"mappings":"gBAAA"}"#;

    fn map_names(json: &str) -> serde_json::Value {
        serde_json::from_str::<serde_json::Value>(json).unwrap()[FUNCTION_NAMES_FIELD].clone()
    }

    #[test]
    fn test_move_function_names() {
        let names = name_section(&[(1, name_map(&[(0, "f")]))]);
        let wasm = module(&[("name", &names), (SOURCE_MAPPING_URL, b"\x01x")]);
        let (json, stripped) = move_function_names(MAP, &wasm, true).unwrap();
        assert_eq!(map_names(&json), serde_json::json!(["f"]));
        assert_eq!(stripped, remove_custom_section(&wasm, "name").unwrap());
        let (json, kept) = move_function_names(MAP, &wasm, false).unwrap();
        assert_eq!(map_names(&json), serde_json::json!(["f"]));
        assert_eq!(kept, wasm);
        // Without a name section the map is unchanged.
        assert_eq!(
            move_function_names(MAP, &module(&[]), true).unwrap(),
            (MAP.to_string(), module(&[]))
        );
    }

    #[test]
    fn test_move_function_names_fails_when_names_are_unreadable() {
        let mut unreadable = name_map(&[(0, "f")]);
        *unreadable.last_mut().unwrap() = 0xff;
        let wasm = module(&[("name", &name_section(&[(1, unreadable)]))]);
        assert!(move_function_names(MAP, &wasm, true).is_err());
    }

    #[test]
    fn test_remove_custom_section() {
        let wasm = module(&[("name", b"\0"), (SOURCE_MAPPING_URL, b"\x01x")]);
        let stripped = remove_custom_section(&wasm, "name").unwrap();
        assert!(custom_section(&stripped, "name").unwrap().is_none());
        assert!(custom_section(&stripped, SOURCE_MAPPING_URL)
            .unwrap()
            .is_some());
        // The type, function and code sections are unchanged.
        assert_eq!(stripped[..24], wasm[..24]);
        assert_eq!(remove_custom_section(&stripped, "name").unwrap(), stripped);
    }

    fn roots(crate_dir: &str, workspace_root: &str) -> SourceRoots {
        SourceRoots {
            crate_dir: crate_dir.into(),
            workspace_root: workspace_root.into(),
            cargo_home: Some("/home/u/.cargo".into()),
            rust_src: Some(RustSrc {
                commit_hash: "abc".into(),
                dir: "/home/u/.rustup/toolchains/beta/lib/rustlib/src/rust".into(),
            }),
        }
    }

    fn sources(map: &RelocatedMap) -> serde_json::Value {
        serde_json::from_str::<serde_json::Value>(&map.json).unwrap()["sources"].clone()
    }

    #[test]
    fn test_relocate_map() {
        let json = r#"{"version":3,"sources":[
            "../../src/main.rs",
            "../../../../rustc/abc/library/core/src/panicking.rs",
            "/home/u/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/js-sys-0.3.106/src/lib.rs",
            "/home/u/.cargo/git/checkouts/workers-rs-3f1c/1d668cf/worker/src/lib.rs",
            "/opt/vendor/src/lib.rs",
            "/home/u/.rustup/toolchains/beta/lib/rustlib/src/rust/library/core/src/option.rs",
            "/home/u/.rustup/toolchains/nightly/lib/rustlib/src/rust/library/core/src/option.rs"
        ],"names":[],"mappings":"gBAAA"}"#;
        let map = relocate_map(
            json,
            Path::new("/w/crate/target/out"),
            &roots("/w/crate", "/w/crate"),
            "index_bg.wasm",
            false,
        )
        .unwrap();
        assert!(map.has_crate_sources);
        assert_eq!(
            sources(&map),
            serde_json::json!([
                "src/main.rs",
                "/rustc/abc/library/core/src/panicking.rs",
                "js-sys-0.3.106/src/lib.rs",
                "workers-rs-3f1c/1d668cf/worker/src/lib.rs",
                "/opt/vendor/src/lib.rs",
                // The building toolchain's `rust-src`, named like the
                // precompiled standard library's sources, but not another's.
                "/rustc/abc/library/core/src/option.rs",
                "/home/u/.rustup/toolchains/nightly/lib/rustlib/src/rust/library/core/src/option.rs"
            ])
        );
        let value: serde_json::Value = serde_json::from_str(&map.json).unwrap();
        assert_eq!(value["file"], "index_bg.wasm");
        assert_eq!(value["mappings"], "gBAAA");
    }

    #[test]
    fn test_source_path() {
        let path = |source, link_dir| {
            source_path(source, Path::new(link_dir))
                .to_string_lossy()
                .replace('\\', "/")
        };
        // A root without a drive stays, whichever separator it uses.
        for link_dir in ["/w/out", r"C:\w\out"] {
            for source in [
                "/rustc/abc/library/core/src/lib.rs",
                r"\rustc\abc\library\core\src\lib.rs",
            ] {
                assert_eq!(path(source, link_dir), "/rustc/abc/library/core/src/lib.rs");
            }
        }
        assert_eq!(path("/w/a/../src/lib.rs", "/w/out"), "/w/src/lib.rs");
        assert_eq!(path("../src/lib.rs", "/w/out"), "/w/src/lib.rs");
        #[cfg(windows)]
        {
            assert_eq!(path(r"..\src\lib.rs", r"C:\w\out"), "C:/w/src/lib.rs");
            assert_eq!(path(r"D:\u\..\src\lib.rs", r"C:\w\out"), "D:/src/lib.rs");
        }
    }

    #[test]
    fn test_relocate_map_workspace_member() {
        // The crate and a path dependency are both members of the workspace at /w.
        let json = r#"{"version":3,"sources":["../../app/src/main.rs","../../lib/src/lib.rs"],"names":[],"mappings":"gBAAA"}"#;
        let map = relocate_map(
            json,
            Path::new("/w/target/out"),
            &roots("/w/app", "/w"),
            "x.wasm",
            false,
        )
        .unwrap();
        assert!(map.has_crate_sources);
        assert_eq!(
            sources(&map),
            serde_json::json!(["app/src/main.rs", "lib/src/lib.rs"])
        );
    }

    #[test]
    fn test_relocate_map_remapped_workspace_member() {
        // With `--remap-path-prefix=/w=`, DWARF names a member's sources
        // relative to the workspace root, where Cargo runs rustc.
        let json = r#"{"version":3,"sources":["app/src/main.rs","lib/src/lib.rs"],"names":[],"mappings":"gBAAA"}"#;
        let map = relocate_map(
            json,
            Path::new("/w"),
            &roots("/w/app", "/w"),
            "x.wasm",
            false,
        )
        .unwrap();
        assert!(map.has_crate_sources);
        assert_eq!(
            sources(&map),
            serde_json::json!(["app/src/main.rs", "lib/src/lib.rs"])
        );
    }

    #[test]
    fn test_relocate_map_without_crate_sources() {
        let json = r#"{"version":3,"sources":["/rustc/abc/library/core/src/panicking.rs"],"names":[],"mappings":"gBAAA"}"#;
        let map = relocate_map(
            json,
            Path::new("/w/out"),
            &roots("/w/crate", "/w/crate"),
            "x.wasm",
            false,
        )
        .unwrap();
        assert!(!map.has_crate_sources);
    }

    #[test]
    fn test_relocate_map_keeps_scopes() {
        // wasm-bindgen names sources by their absolute DWARF paths.
        let json = r#"{"version":3,"sources":["/w/crate/src/lib.rs"],"names":["f"],"mappings":"gBAAA","scopes":["BFAAA,CBA"],"ranges":["EGgBAA,FC"]}"#;
        let map = relocate_map(
            json,
            Path::new("/w/crate"),
            &roots("/w/crate", "/w/crate"),
            "index_bg.wasm",
            false,
        )
        .unwrap();
        assert!(map.has_crate_sources);
        let value: serde_json::Value = serde_json::from_str(&map.json).unwrap();
        assert_eq!(value["sources"], serde_json::json!(["src/lib.rs"]));
        assert_eq!(value["scopes"], serde_json::json!(["BFAAA,CBA"]));
        assert_eq!(value["ranges"], serde_json::json!(["EGgBAA,FC"]));
        // Without texts, as for release builds, the map is as before.
        assert_eq!(
            map.json,
            r#"{"file":"index_bg.wasm","mappings":"gBAAA","names":["f"],"ranges":["EGgBAA,FC"],"scopes":["BFAAA,CBA"],"sources":["src/lib.rs"],"version":3}"#
        );
    }

    #[test]
    fn test_relocate_map_embeds_texts() {
        let dir = std::env::temp_dir().join(format!("wb-texts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _guard = crate::build::utils::TempDir(dir.clone());
        let file = |path: &str, text: &str| {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            // With `/`, as the map's labels have it on Windows too.
            path.to_str().unwrap().replace('\\', "/")
        };
        let lib = file("w/src/lib.rs", "workspace");
        let registry = file(
            "cargo/registry/src/index.crates.io-1949cf8c6b5b557f/js-sys-0.3.106/src/lib.rs",
            "registry",
        );
        let path_dep = file("dep/src/lib.rs", "path dependency");
        file("rust-src/library/core/src/panicking.rs", "std");
        // As `-Z build-std` names the sources it compiles.
        let build_std = file("rust-src/library/core/src/option.rs", "build-std");
        file(
            "rust-src/library/vendor/dlmalloc-0.2.14/src/dlmalloc.rs",
            "vendored",
        );
        let json = serde_json::json!({
            "version": 3,
            "sources": [
                lib,
                registry,
                path_dep,
                // On Windows, these must not take the drive of `dir`.
                "/rustc/abc/library/core/src/panicking.rs",
                "/rustc/def/library/core/src/panicking.rs",
                build_std,
                "src/missing.rs",
                // The precompiled std's vendored crates.
                "/rust/deps/dlmalloc-0.2.14/src/dlmalloc.rs",
                "/rust/deps/hashbrown-0.17.1/src/map.rs",
            ],
            "names": [],
            "mappings": "gBAAA",
        })
        .to_string();
        let roots = |rust_src: bool| SourceRoots {
            crate_dir: dir.join("w"),
            workspace_root: dir.join("w"),
            cargo_home: Some(dir.join("cargo")),
            rust_src: rust_src.then(|| RustSrc {
                commit_hash: "abc".into(),
                dir: dir.join("rust-src"),
            }),
        };
        let relocate = |rust_src, texts| {
            relocate_map(&json, &dir.join("w"), &roots(rust_src), "x.wasm", texts)
        };
        let map = relocate(true, true).unwrap();
        let value: serde_json::Value = serde_json::from_str(&map.json).unwrap();
        // The labels are as without the texts, with the build-std source
        // named like the precompiled std's. The std source of another commit,
        // the missing file and the vendored crate rust-src lacks have no text.
        let release = relocate(true, false).unwrap();
        assert_eq!(value["sources"], sources(&release));
        assert_eq!(
            value["sources"],
            serde_json::json!([
                "src/lib.rs",
                "js-sys-0.3.106/src/lib.rs",
                path_dep,
                "/rustc/abc/library/core/src/panicking.rs",
                "/rustc/def/library/core/src/panicking.rs",
                "/rustc/abc/library/core/src/option.rs",
                "src/missing.rs",
                "/rust/deps/dlmalloc-0.2.14/src/dlmalloc.rs",
                "/rust/deps/hashbrown-0.17.1/src/map.rs"
            ])
        );
        assert_eq!(
            value["sourcesContent"],
            serde_json::json!([
                "workspace",
                "registry",
                "path dependency",
                "std",
                null,
                "build-std",
                null,
                "vendored",
                null
            ])
        );
        // Without the component, `/rustc/…` sources have no text, and other
        // paths stay as they are.
        let map = relocate(false, true).unwrap();
        let value: serde_json::Value = serde_json::from_str(&map.json).unwrap();
        assert_eq!(value["sourcesContent"][3], serde_json::Value::Null);
        assert_eq!(value["sourcesContent"][7], serde_json::Value::Null);
        assert_eq!(value["sources"][5], build_std);
        // A map without texts has no `sourcesContent`.
        let release: serde_json::Value = serde_json::from_str(&release.json).unwrap();
        assert!(release.get("sourcesContent").is_none());
    }

    #[test]
    fn test_relocate_map_without_rust_src() {
        let json = r#"{"version":3,"sources":["/home/u/.rustup/toolchains/beta/lib/rustlib/src/rust/library/core/src/option.rs"],"names":[],"mappings":"gBAAA"}"#;
        let mut roots = roots("/w/crate", "/w/crate");
        roots.rust_src = None;
        let map = relocate_map(json, Path::new("/w/out"), &roots, "x.wasm", false).unwrap();
        assert_eq!(
            sources(&map),
            serde_json::json!([
                "/home/u/.rustup/toolchains/beta/lib/rustlib/src/rust/library/core/src/option.rs"
            ])
        );
    }

    #[test]
    fn test_rust_src_in() {
        let sysroot = std::env::temp_dir().join(format!("wb-rust-src-{}", std::process::id()));
        fs::create_dir_all(sysroot.join("lib/rustlib/src/rust")).unwrap();
        let version = |hash: &str| format!("rustc 1.99.0\nbinary: rustc\n{hash}host: x\n");
        let release = version("commit-hash: b940084d7eb6\n");
        // Without a component installed from a release, e.g. a locally
        // built toolchain's link to its checkout, nothing is renamed.
        assert!(rust_src_in(&sysroot, &release).is_none());
        fs::write(sysroot.join("lib/rustlib/manifest-rust-src"), "").unwrap();
        let rust_src = rust_src_in(&sysroot, &release).unwrap();
        assert_eq!(rust_src.commit_hash, "b940084d7eb6");
        assert_eq!(rust_src.dir, sysroot.join("lib/rustlib/src/rust"));
        // Nor without a commit.
        assert!(rust_src_in(&sysroot, &version("commit-hash: unknown\n")).is_none());
        assert!(rust_src_in(&sysroot, &version("")).is_none());
        fs::remove_dir_all(&sysroot).unwrap();
    }

    #[test]
    fn test_relocate_map_rejects_empty_map() {
        let json = r#"{"version":3,"sources":[],"names":[],"mappings":""}"#;
        assert!(relocate_map(
            json,
            Path::new("/w/out"),
            &roots("/w/crate", "/w/crate"),
            "x.wasm",
            false
        )
        .is_err());
    }
}

//! Wasm compilation hints.
//!
//! V8 compiles a Wasm function on its first call, so a Worker's first request
//! waits for every function it runs to compile. A
//! `metadata.code.compilation_priority` section lists functions for V8 to
//! compile while the module loads instead. The build lists the functions of
//! workers-rs and its dependencies that first requests run (`hints/sdk.txt`),
//! by name, and resolves them through the module's name section. V8 ignores
//! the section unless the runtime enables it, and ignores a malformed one.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::build::PBAR;
use crate::source_map::{custom_section, function_names, remove_custom_section};
use crate::wasm_util::{
    append_u32_leb128, append_wasm_name, ensure_wasm_header, read_u32_leb128, read_wasm_name,
};

const SECTION: &str = "metadata.code.compilation_priority";

/// The functions of the SDK and its dependencies that first requests run.
const SDK_NAMES: &str = include_str!("hints/sdk.txt");

/// Add compilation hints for the SDK's functions to each module in
/// `out_dir`. With `drop_debug_info`, the name and DWARF sections, which the
/// build kept from wasm-opt only to resolve the names, are removed afterwards.
pub(crate) fn add_compilation_hints(out_dir: &Path, drop_debug_info: bool) -> Result<()> {
    let names: Vec<&str> = list_entries(SDK_NAMES).collect();

    for entry in fs::read_dir(out_dir)? {
        let path = entry?.path();
        if path.extension().and_then(|s| s.to_str()) != Some("wasm") {
            continue;
        }
        let wasm = fs::read(&path).with_context(|| format!("Failed to read {}", path.display()))?;
        if custom_section(&wasm, "name")?.is_none() {
            PBAR.warn(&format!(
                "{} has no name section, so it gets no compilation hints. Keep it: don't set \
                 `strip = true` in the Cargo profile.",
                path.display()
            ));
            continue;
        }
        let (mut hinted, count) = add_hints(&wasm, &names)
            .with_context(|| format!("Failed to add compilation hints to {}", path.display()))?;
        log::info!(
            "compilation hints for {count} functions in {}",
            path.display()
        );
        if drop_debug_info {
            hinted = remove_debug_info(&hinted)?;
        }
        fs::write(&path, hinted).with_context(|| format!("Failed to write {}", path.display()))?;
    }
    Ok(())
}

/// The module without the name section and DWARF's `.debug_*` sections,
/// which the build kept only to resolve the hints.
fn remove_debug_info(wasm: &[u8]) -> Result<Vec<u8>> {
    let mut pos = 0;
    ensure_wasm_header(wasm, &mut pos)?;
    let mut out = wasm[..pos].to_vec();
    while pos < wasm.len() {
        let start = pos;
        let id = wasm[pos];
        pos += 1;
        let len = read_u32_leb128(wasm, &mut pos)? as usize;
        let end = pos
            .checked_add(len)
            .filter(|end| *end <= wasm.len())
            .context("invalid wasm section length")?;
        let debug = id == 0 && {
            let name = read_wasm_name(wasm, &mut pos, end)?;
            name == "name" || name.starts_with(".debug_")
        };
        if !debug {
            out.extend_from_slice(&wasm[start..end]);
        }
        pos = end;
    }
    Ok(out)
}

/// The names of a list: one a line, with `#` starting a comment.
fn list_entries(list: &str) -> impl Iterator<Item = &str> {
    list.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

/// Legacy symbol names leave out generic arguments, so one name can stand
/// for many instantiations, most of which a request doesn't run. A name
/// more functions than this have is skipped.
const MAX_MATCHES: usize = 8;

/// `wasm` with a compilation-priority section, replacing any it has, for the
/// functions `names` names, and how many those are. A name the module has no
/// function of, or more than `MAX_MATCHES`, is skipped.
fn add_hints(wasm: &[u8], names: &[&str]) -> Result<(Vec<u8>, usize)> {
    let wasm = remove_custom_section(wasm, SECTION)?;
    let mut by_name: HashMap<String, Vec<u32>> = HashMap::new();
    for (index, name) in function_names(&wasm)?.iter().enumerate() {
        if !name.is_empty() {
            by_name
                .entry(normalize(name))
                .or_default()
                .push(index.try_into()?);
        }
    }
    let funcs: BTreeSet<u32> = names
        .iter()
        .filter_map(|name| by_name.get(*name))
        .filter(|funcs| funcs.len() <= MAX_MATCHES)
        .flatten()
        .copied()
        .collect();
    if funcs.is_empty() {
        return Ok((wasm, 0));
    }
    let hinted = insert_before_code(&wasm, &section(&funcs)?)?;
    Ok((hinted, funcs.len()))
}

/// A function name without what differs between builds of the same code:
/// the crate disambiguators of v0 symbols (`worker[ff306b25e0bc7703]::`),
/// the hash suffix of legacy ones (`::h0123456789abcdef`), which demangling
/// leaves on a symbol LLVM renamed, and LLVM's `.123` renaming suffix.
fn normalize(name: &str) -> String {
    // LLVM's suffix for local symbols it renamed apart.
    let name = match name.rsplit_once('.') {
        Some((path, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => path,
        _ => name,
    };
    let name = strip_legacy_hash(name);
    let mut out = String::with_capacity(name.len());
    let mut rest = name.as_str();
    while let Some(open) = rest.find('[') {
        let (before, after) = rest.split_at(open);
        out.push_str(before);
        match after[1..].find(']') {
            // Disambiguators are 64-bit hashes; shorter brackets, such as
            // LLVM's `[1]`, are part of the name.
            Some(close) if (8..=16).contains(&close) && is_hex(&after[1..=close]) => {
                rest = &after[close + 2..];
            }
            _ => {
                out.push('[');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `name` without the `::h0123456789abcdef` of legacy symbols, which ends
/// the path, before wasm-bindgen's suffixes such as ` externref shim`.
fn strip_legacy_hash(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(i) = rest.find("::h") {
        let hash = rest
            .get(i + 3..i + 19)
            .filter(|h| h.len() == 16 && is_hex(h));
        let ends = rest.as_bytes().get(i + 19).is_none_or(|&b| b == b' ');
        out.push_str(&rest[..i]);
        if hash.is_some() && ends {
            rest = &rest[i + 19..];
        } else {
            out.push_str("::h");
            rest = &rest[i + 3..];
        }
    }
    out.push_str(rest);
    out
}

fn is_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// The compilation-priority section for `funcs`, which ascend as V8
/// requires: each entry is a function index, a byte offset of 0 (the whole
/// function), a hint length of 1 and a compilation priority of 0, without an
/// optimization priority, so V8 tiers the functions up as usual.
fn section(funcs: &BTreeSet<u32>) -> Result<Vec<u8>> {
    let mut payload = Vec::new();
    append_wasm_name(&mut payload, SECTION)?;
    append_u32_leb128(&mut payload, funcs.len().try_into()?);
    for &func in funcs {
        append_u32_leb128(&mut payload, func);
        payload.extend_from_slice(&[0, 1, 0]);
    }
    let mut section = vec![0];
    append_u32_leb128(&mut section, payload.len().try_into()?);
    section.extend_from_slice(&payload);
    Ok(section)
}

/// `wasm` with `section` just before its code section, where V8 reads
/// compilation hints.
fn insert_before_code(wasm: &[u8], section: &[u8]) -> Result<Vec<u8>> {
    let mut pos = 0;
    ensure_wasm_header(wasm, &mut pos)?;
    while pos < wasm.len() {
        let start = pos;
        let id = wasm[pos];
        pos += 1;
        let len = read_u32_leb128(wasm, &mut pos)? as usize;
        if id == 10 {
            return Ok([&wasm[..start], section, &wasm[start..]].concat());
        }
        pos = pos
            .checked_add(len)
            .filter(|end| *end <= wasm.len())
            .ok_or_else(|| anyhow::anyhow!("invalid wasm section length"))?;
    }
    bail!("the module has no code section")
}

#[cfg(test)]
mod test {
    use super::*;

    /// A module of `names.len()` functions of type [] -> [], function `i`
    /// named `names[i]` unless that is empty, then the custom `after`.
    fn module(names: &[&str], after: &[(&str, &[u8])]) -> Vec<u8> {
        let n = names.len() as u32;
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        let push = |wasm: &mut Vec<u8>, id: u8, payload: &[u8]| {
            wasm.push(id);
            append_u32_leb128(wasm, payload.len() as u32);
            wasm.extend_from_slice(payload);
        };
        push(&mut wasm, 1, &[1, 0x60, 0, 0]);
        let mut funcs = Vec::new();
        append_u32_leb128(&mut funcs, n);
        funcs.extend(std::iter::repeat_n(0, names.len()));
        push(&mut wasm, 3, &funcs);
        let mut code = Vec::new();
        append_u32_leb128(&mut code, n);
        for _ in names {
            code.extend_from_slice(&[2, 0, 0x0b]);
        }
        push(&mut wasm, 10, &code);
        let mut map = Vec::new();
        let named: Vec<_> = names
            .iter()
            .enumerate()
            .filter(|(_, n)| !n.is_empty())
            .collect();
        append_u32_leb128(&mut map, named.len() as u32);
        for (i, name) in named {
            append_u32_leb128(&mut map, i as u32);
            append_wasm_name(&mut map, name).unwrap();
        }
        let mut name_section = Vec::new();
        append_wasm_name(&mut name_section, "name").unwrap();
        name_section.push(1);
        append_u32_leb128(&mut name_section, map.len() as u32);
        name_section.extend_from_slice(&map);
        push(&mut wasm, 0, &name_section);
        for (name, content) in after {
            let mut payload = Vec::new();
            append_wasm_name(&mut payload, name).unwrap();
            payload.extend_from_slice(content);
            push(&mut wasm, 0, &payload);
        }
        wasm
    }

    /// The function indices a module's compilation-priority section lists,
    /// checking each entry is offset 0, length 1, priority 0.
    fn hinted(wasm: &[u8]) -> Vec<u32> {
        let range = custom_section(wasm, SECTION).unwrap().unwrap();
        let mut pos = range.start + 1;
        read_u32_leb128(wasm, &mut pos).unwrap();
        read_wasm_name(wasm, &mut pos, range.end).unwrap();
        let mut funcs = Vec::new();
        for _ in 0..read_u32_leb128(wasm, &mut pos).unwrap() {
            funcs.push(read_u32_leb128(wasm, &mut pos).unwrap());
            assert_eq!(wasm[pos..pos + 3], [0, 1, 0]);
            pos += 3;
        }
        assert_eq!(pos, range.end);
        funcs
    }

    #[test]
    fn test_normalize() {
        for (name, normalized) in [
            (
                "<worker[ff306b25e0bc7703]::router::Router<()>>::add_handler",
                "<worker::router::Router<()>>::add_handler",
            ),
            (
                "<&mut serde_json[cf37e37b2ca4562]::ser::Serializer<&mut alloc[42d2b33bd937efdb]::vec::Vec<u8>>>::serialize_str",
                "<&mut serde_json::ser::Serializer<&mut alloc::vec::Vec<u8>>>::serialize_str",
            ),
            ("worker::router::Router::run::h0123456789abcdef", "worker::router::Router::run"),
            (
                "<alloc::string::String as core::fmt::Write>::write_str::h7137dd920f50a55d.747",
                "<alloc::string::String as core::fmt::Write>::write_str",
            ),
            ("f::g.17", "f::g"),
            (
                "wasm_bindgen::convert::closures::_::invoke::h08cee975e5cd7d77 externref shim",
                "wasm_bindgen::convert::closures::_::invoke externref shim",
            ),
            ("f::hash_one", "f::hash_one"),
            ("f::h0123456789abcdefg", "f::h0123456789abcdefg"),
            (
                "<alloc[42d2b33bd937efdb]::raw_vec::RawVecInner>::finish_grow[1]",
                "<alloc::raw_vec::RawVecInner>::finish_grow[1]",
            ),
            ("[u8]::len", "[u8]::len"),
            ("f::hello", "f::hello"),
            ("unterminated[ff306b25e0bc7703", "unterminated[ff306b25e0bc7703"),
            ("__externref_table_alloc", "__externref_table_alloc"),
        ] {
            assert_eq!(normalize(name), normalized, "{name}");
        }
    }

    #[test]
    fn test_add_hints() {
        let wasm = module(
            &[
                "a[0123456789abcdef]::f",
                "",
                "b::g",
                "c::dup",
                "c::dup",
                "a::unlisted",
            ],
            &[("producers", b"\0")],
        );
        let (out, count) =
            add_hints(&wasm, &["c::dup", "a::f", "missing", "b::g", "a::f"]).unwrap();
        assert_eq!(count, 4);
        assert_eq!(hinted(&out), [0, 2, 3, 4]);
        // The section goes just before the code section, and nothing else moves.
        let section = custom_section(&out, SECTION).unwrap().unwrap();
        let code = section.start;
        assert_eq!(out[section.end], 10);
        assert_eq!(out[..code], wasm[..code]);
        assert_eq!(out[section.end..], wasm[code..]);
        // Hinting again replaces the section.
        assert_eq!(add_hints(&out, &["c::dup", "a::f", "b::g"]).unwrap().0, out);
        let (again, _) = add_hints(&out, &["b::g"]).unwrap();
        assert_eq!(hinted(&again), [2]);
    }

    #[test]
    fn test_add_hints_ambiguous() {
        let many: Vec<&str> = std::iter::repeat_n("g::many", MAX_MATCHES + 1).collect();
        let few: Vec<&str> = std::iter::repeat_n("f::few", MAX_MATCHES).collect();
        let wasm = module(&[few.as_slice(), &many].concat(), &[]);
        // Up to MAX_MATCHES functions of a name are hinted, more aren't.
        let (out, count) = add_hints(&wasm, &["f::few", "g::many"]).unwrap();
        assert_eq!(hinted(&out), (0..MAX_MATCHES as u32).collect::<Vec<_>>());
        assert_eq!(count, MAX_MATCHES);
    }

    #[test]
    fn test_add_hints_without_names() {
        let wasm = module(&["", ""], &[]);
        let (out, count) = add_hints(&wasm, &["a::f"]).unwrap();
        assert_eq!((out, count), (wasm.clone(), 0));
        let (out, count) = add_hints(&module(&["b::g"], &[]), &["a::f"]).unwrap();
        assert_eq!(count, 0);
        assert!(custom_section(&out, SECTION).unwrap().is_none());
    }

    #[test]
    fn test_section_encoding() {
        let funcs = BTreeSet::from([2, 300]);
        let mut expected = vec![0, 45, 34];
        expected.extend_from_slice(SECTION.as_bytes());
        expected.extend_from_slice(&[2, 2, 0, 1, 0, 0xac, 0x02, 0, 1, 0]);
        assert_eq!(section(&funcs).unwrap(), expected);
    }

    #[test]
    fn test_list_entries() {
        let list = "# comment\n\n  a::f  \nb::g\n# c::h\n";
        assert_eq!(list_entries(list).collect::<Vec<_>>(), ["a::f", "b::g"]);
    }

    #[test]
    fn test_sdk_names_are_normalized_and_sorted() {
        let names: Vec<_> = list_entries(SDK_NAMES).collect();
        assert!(!names.is_empty());
        for name in &names {
            assert_eq!(normalize(name), *name);
        }
        assert!(names.windows(2).all(|w| w[0] < w[1]), "sdk.txt is sorted");
    }

    #[test]
    fn test_add_compilation_hints() {
        let dir = std::env::temp_dir().join(format!("wb-hints-{}", std::process::id()));
        let out_dir = dir.join("build");
        fs::create_dir_all(&out_dir).unwrap();
        let sdk_name = list_entries(SDK_NAMES).next().unwrap();
        let wasm = module(
            &["app[0123456789abcdef]::handler", sdk_name],
            &[(".debug_info", b"dwarf"), ("producers", b"rustc")],
        );
        fs::write(out_dir.join("index_bg.wasm"), &wasm).unwrap();
        fs::write(out_dir.join("index.js"), "").unwrap();

        add_compilation_hints(&out_dir, false).unwrap();
        let out = fs::read(out_dir.join("index_bg.wasm")).unwrap();
        assert_eq!(hinted(&out), [1]);
        assert!(custom_section(&out, "name").unwrap().is_some());
        assert!(custom_section(&out, ".debug_info").unwrap().is_some());

        add_compilation_hints(&out_dir, true).unwrap();
        let out = fs::read(out_dir.join("index_bg.wasm")).unwrap();
        assert_eq!(hinted(&out), [1]);
        assert!(custom_section(&out, "name").unwrap().is_none());
        assert!(custom_section(&out, ".debug_info").unwrap().is_none());
        assert!(custom_section(&out, "producers").unwrap().is_some());
        fs::remove_dir_all(&dir).unwrap();
    }
}

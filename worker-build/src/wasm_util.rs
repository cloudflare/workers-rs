//! Reading and writing pieces of the Wasm binary format.

use std::ops::Range;

use anyhow::{anyhow, bail, Result};

/// Check the module header at `pos` and move past it.
pub(crate) fn ensure_wasm_header(bytes: &[u8], pos: &mut usize) -> Result<()> {
    if bytes.get(*pos..*pos + 8) != Some(b"\0asm\x01\0\0\0") {
        anyhow::bail!("invalid wasm header");
    }
    *pos += 8;
    Ok(())
}

pub(crate) fn read_wasm_name<'a>(
    bytes: &'a [u8],
    pos: &mut usize,
    limit: usize,
) -> Result<&'a str> {
    let len = read_u32_leb128(bytes, pos)? as usize;
    let end = pos
        .checked_add(len)
        .filter(|end| *end <= limit)
        .ok_or_else(|| anyhow::anyhow!("invalid wasm name"))?;
    let name = std::str::from_utf8(&bytes[*pos..end])?;
    *pos = end;
    Ok(name)
}

pub(crate) fn append_wasm_name(bytes: &mut Vec<u8>, name: &str) -> Result<()> {
    append_u32_leb128(bytes, name.len().try_into()?);
    bytes.extend_from_slice(name.as_bytes());
    Ok(())
}

pub(crate) fn read_u32_leb128(bytes: &[u8], pos: &mut usize) -> Result<u32> {
    let mut result = 0u32;
    let mut shift = 0;

    loop {
        let byte = *bytes
            .get(*pos)
            .ok_or_else(|| anyhow::anyhow!("invalid LEB128 value"))?;
        *pos += 1;

        result |= u32::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }

        shift += 7;
        if shift >= 32 {
            anyhow::bail!("LEB128 value overflow");
        }
    }
}

pub(crate) fn append_u32_leb128(bytes: &mut Vec<u8>, mut value: u32) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        bytes.push(byte);
        if value == 0 {
            break;
        }
    }
}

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

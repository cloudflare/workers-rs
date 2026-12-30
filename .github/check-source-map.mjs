// Checks the source map worker-build wrote for a module: CI runs it after
// building an example with `source-map = true`, so that the real wasm-bindgen
// `--source-map` and wasm-opt's map update are covered, not only the unit
// tests' hand-written maps.
//
// Usage: node .github/check-source-map.mjs <module> <map> <crate source> [dev],
// where the crate source is the label of the crate's `src/lib.rs` in the map,
// which is relative to the workspace, the directory this runs in. With `dev`,
// the map is a `--dev` build's with `source-map-variables = true`.

import { readFileSync } from "node:fs";

const [wasmPath, mapPath, crateSource, mode] = process.argv.slice(2);
const dev = mode === "dev";
const wasm = readFileSync(wasmPath);
const map = JSON.parse(readFileSync(mapPath, "utf8"));

function check(ok, message) {
  if (!ok) {
    console.error(`${mapPath}: ${message}`);
    process.exit(1);
  }
}

function leb128(buf, pos) {
  let value = 0;
  let shift = 0;
  let byte;
  do {
    byte = buf[pos++];
    value += (byte & 0x7f) * 2 ** shift;
    shift += 7;
  } while (byte & 0x80);
  return [value, pos];
}

// The module's custom sections by name, and the range of its code section's
// contents, which the map's offsets point into.
check(wasm.readUInt32LE(0) === 0x6d736100, `${wasmPath} is not a Wasm module`);
const custom = new Map();
let code;
for (let pos = 8; pos < wasm.length; ) {
  const id = wasm[pos++];
  let size;
  [size, pos] = leb128(wasm, pos);
  const end = pos + size;
  if (id === 0) {
    const [length, start] = leb128(wasm, pos);
    custom.set(wasm.toString("utf8", start, start + length), wasm.subarray(start + length, end));
  } else if (id === 10) {
    code = [pos, end];
  }
  pos = end;
}
check(code, `${wasmPath} has no code section`);

const url = custom.get("sourceMappingURL");
check(url, `${wasmPath} has no sourceMappingURL section`);
const [urlLength, urlStart] = leb128(url, 0);
const recorded = url.toString("utf8", urlStart, urlStart + urlLength);
check(recorded === "index_bg.wasm.map", `sourceMappingURL is ${recorded}`);

check(map.version === 3, "not a version 3 source map");
// The crate's own source, not only its dependencies': with the release
// profile's `debug = 0`, that shows worker-build raised the debug level.
check(map.sources.includes(crateSource), `no ${crateSource} among the sources`);

// Every mapping is in the module's code section, so the map describes the
// module wasm-opt wrote, not the one wasm-bindgen wrote before it.
const digits = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
let offset = 0;
let mappings = 0;
check(!map.mappings.includes(";"), "mappings span more than one line");
for (const segment of map.mappings.split(",").filter(Boolean)) {
  let value = 0;
  let shift = 0;
  for (const c of segment) {
    const digit = digits.indexOf(c);
    check(digit >= 0, `invalid character ${c} in mappings`);
    value += (digit & 31) * 2 ** shift;
    shift += 5;
    if (!(digit & 32)) break;
  }
  offset += value & 1 ? -Math.floor(value / 2) : Math.floor(value / 2);
  check(offset >= code[0] && offset <= code[1], `mapping at ${offset} is outside the code section`);
  mappings++;
}
check(mappings > 0, "no mappings");

check(Array.isArray(map.scopes) && map.scopes.some((scopes) => scopes), "no scopes");
check(Array.isArray(map.ranges) && map.ranges.some((ranges) => ranges), "no ranges");

let summary;
if (dev) {
  // A dev map embeds each source's text, and with `source-map-variables`,
  // its scopes list variables (`D` items) that its ranges bind (`G` items).
  const text = map.sourcesContent?.[map.sources.indexOf(crateSource)];
  check(text === readFileSync(crateSource, "utf8"), `sourcesContent is not ${crateSource}'s text`);
  const has = (lists, tag) =>
    lists.some((list) => list?.split(",").some((item) => item.startsWith(tag)));
  check(has(map.scopes, "D"), "no variables in the scopes");
  check(has(map.ranges, "G"), "no variable bindings in the ranges");
  summary = "source text and variables";
} else {
  // With the release profile's `debug = 0`, the function names move from the
  // module's name section into the map.
  check(map.x_cloudflare_wasm_function_names?.length > 0, "no x_cloudflare_wasm_function_names");
  check(!custom.has("name"), `${wasmPath} still has a name section`);
  summary = `${map.x_cloudflare_wasm_function_names.length} function names`;
}

console.log(
  `${mapPath}: ${mappings} mappings into the code section, ${map.sources.length} sources, ` +
    `scopes and ranges, ${summary}`
);

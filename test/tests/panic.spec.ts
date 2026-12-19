import { describe, test, expect } from "vitest";
import { mf, mfUrl } from "./mf";
import { manifest } from "./manifest";

// Only a panic=unwind build has wasm-bindgen's PanicError. Without it a panic
// aborts, which locally ends the workerd process rather than its isolate.
const glue = manifest.modules["build/index_bg.js"].contents as string;
const unwind = glue.includes("PanicError");

async function count(id: string): Promise<number> {
  const resp = await mf.dispatchFetch(`${mfUrl}durable/${id}`);
  return parseInt((await resp.text()).match(/unstored_count: (\d+)/)![1]);
}

describe.runIf(unwind)("panic=unwind", () => {
  test("a panic fails its request and keeps the instance", async () => {
    const id = `UNWIND_${Date.now()}_${Math.random()}`;
    const before = await count(id);

    for (let i = 0; i < 3; i++) {
      const resp = await mf.dispatchFetch(`${mfUrl}test-panic`);
      expect(resp.status).toBe(500);
      const text = await resp.text();
      expect(text).toContain("PanicError:");
      expect(text).toContain("Intentional panic");
    }

    expect(await count(id)).toBe(before + 1);
  });

  test("a panic leaves concurrent requests alone", async () => {
    const [panic, ...others] = await Promise.all([
      mf.dispatchFetch(`${mfUrl}test-panic`),
      mf.dispatchFetch(`${mfUrl}durable/hello`),
      mf.dispatchFetch(`${mfUrl}durable/hello`),
    ]);
    expect(panic.status).toBe(500);
    expect(await panic.text()).toContain("PanicError:");
    for (const resp of others) expect(resp.status).toBe(200);
  });

  test("a JS exception unwinds without aborting", async () => {
    const before = await count("COUNTER");

    const resp = await mf.dispatchFetch(`${mfUrl}test-js-error`);
    expect(resp.status).toBe(500);
    expect(await resp.text()).toContain("Workers runtime canceled");

    expect(await count("COUNTER")).toBe(before + 1);
  });
});

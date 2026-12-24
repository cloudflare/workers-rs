import { describe, test, expect, vi } from "vitest";
import { readFileSync } from "node:fs";
import { mf, mfUrl } from "./mf";

type PreInit = { runs: number; sawStart: boolean; hits: number; square: number };

async function preInit(): Promise<PreInit> {
  const resp = await mf.dispatchFetch(`${mfUrl}pre-init`);
  expect(resp.status).toBe(200);
  return (await resp.json()) as PreInit;
}

describe("#[pre_init]", () => {
  test("the module no longer exports it", () => {
    const module = new WebAssembly.Module(readFileSync("build/index_bg.wasm"));
    const exports = WebAssembly.Module.exports(module).map((e) => e.name);
    expect(exports).toContain("fetch");
    expect(exports).not.toContain("__worker_pre_init");
  });

  test("its state comes from the module", async () => {
    // It ran once, before any start function.
    expect(await preInit()).toEqual({ runs: 1, sawStart: false, hits: 1001, square: 144 });
    expect((await preInit()).hits).toBe(1002);
  });

  test("a new instance after an abort starts from that state", async () => {
    await preInit();
    expect((await preInit()).hits).toBeGreaterThan(1001);

    // With panic=unwind a panic keeps the instance and its state.
    const panicResp = await mf.dispatchFetch(`${mfUrl}panic-strategy`);
    if ((await panicResp.text()) === "unwind") {
      const resp = await mf.dispatchFetch(`${mfUrl}test-panic`);
      expect(resp.status).toBe(500);
      await resp.text();
      expect((await preInit()).hits).toBeGreaterThan(1001);
    }

    // An abort condemns the isolate. Locally workerd ends its process and
    // Miniflare starts another, so connections fail until it is up.
    await expect(mf.dispatchFetch(`${mfUrl}test-abort`)).rejects.toThrow();
    const fresh = await vi.waitFor(preInit, { timeout: 30_000, interval: 100 });
    expect(fresh).toEqual({ runs: 1, sawStart: false, hits: 1001, square: 144 });
  }, 60_000);
});

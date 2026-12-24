import { describe, test, expect } from "vitest";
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

  test("a reset after a panic goes back to that state", async () => {
    await preInit();
    expect((await preInit()).hits).toBeGreaterThan(1001);

    // With panic=abort a panic resets the module. With panic=unwind it
    // doesn't, but an abort does.
    const panicResp = await mf.dispatchFetch(`${mfUrl}test-panic`);
    expect(panicResp.status).toBe(500);
    if ((await panicResp.text()).includes("PanicError:")) {
      expect((await preInit()).hits).toBeGreaterThan(1001);
      const abortResp = await mf.dispatchFetch(`${mfUrl}test-abort`);
      expect(abortResp.status).toBe(500);
      await abortResp.text();
    }

    expect(await preInit()).toEqual({ runs: 1, sawStart: false, hits: 1001, square: 144 });
  });
});

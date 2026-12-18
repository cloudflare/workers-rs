import { describe, test, expect, beforeAll, afterAll } from "vitest";
import { Miniflare } from "miniflare";
import { manifest } from "./manifest";

// Keeps the events of the Worker it tails, which it returns from fetch.
const tail = `let events = [];
export default {
  tail(e) { events.push(...e); },
  fetch() { const out = events; events = []; return Response.json(out); },
};`;

describe("panic stack", () => {
  let mf: Miniflare;
  let url: URL;

  beforeAll(async () => {
    mf = new Miniflare({
      workers: [
        {
          config: {
            name: "test",
            compatibilityDate: "2025-07-24",
            manifest,
            tailConsumers: [{ worker: "tail" }],
          },
        },
        {
          config: {
            name: "tail",
            compatibilityDate: "2025-07-24",
            manifest: { mainModule: "tail.js", modules: { "tail.js": { type: "esm", contents: tail } } },
          },
        },
      ],
    });
    url = await mf.ready;
  });

  afterAll(async () => {
    await mf.dispose();
  });

  // Observability reports a request's exception from its tail event, so the
  // exception must have the stack where the panic happened.
  test("the request's exception has the panic's stack", async () => {
    const resp = await mf.dispatchFetch(`${url}test-panic`);
    expect(resp.status).toBe(500);
    await resp.text();

    const tailWorker = await mf.getWorker("tail");
    let exceptions: { message: string; stack: string }[] = [];
    for (let i = 0; i < 50 && exceptions.length === 0; i++) {
      const events = (await (await tailWorker.fetch("http://tail/")).json()) as any[];
      exceptions = events.flatMap((e) => e.exceptions ?? []);
      if (exceptions.length === 0) await new Promise((r) => setTimeout(r, 100));
    }
    expect(exceptions).toHaveLength(1);
    expect(exceptions[0].message).toContain("Intentional panic");
    // The panic's frames down to the handler, which a stack made after
    // unwinding, or a hung request's, doesn't have.
    expect(exceptions[0].stack).toMatch(
      /core(\[[0-9a-f]+\])?::panicking::panic_fmt[^]*_worker_fetch(\[[0-9a-f]+\])?::fetch/
    );
  });

  // With panic=abort, the panic ends the instance, so a request waiting on it
  // fails with the panic's error rather than hanging until it is canceled.
  // With panic=unwind, it finishes.
  test("a request waiting on the instance when it panics", async () => {
    const waiting = mf.dispatchFetch(`${url}wait/3000`);
    await new Promise((r) => setTimeout(r, 500));
    const panic = await mf.dispatchFetch(`${url}test-panic`);
    const unwind = (await panic.text()).includes("PanicError:");

    const resp = await waiting;
    const text = await resp.text();
    if (unwind) {
      expect(resp.status).toBe(200);
    } else {
      expect(resp.status).toBe(500);
      expect(text).toContain("Rust panic:");
    }
  });
});
